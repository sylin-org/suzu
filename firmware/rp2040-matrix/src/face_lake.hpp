#pragma once

#include <cmath>
#include <cstdint>
#include "face.hpp"

namespace suzu {

class FaceLake final : public Face {
public:
    FaceLake() {
        idle_[0] = Particle{1, 1, 800, 6200};
        idle_[1] = Particle{3, 2, 2900, 6800};
        idle_[2] = Particle{2, 4, 4900, 5800};

        metrics_[0] = Particle{1, 1, 0, 6500};
        metrics_[1] = Particle{3, 3, 1600, 6500};
        metrics_[2] = Particle{3, 1, 3200, 6500};
        metrics_[3] = Particle{1, 3, 4800, 6500};
    }

    void seed(uint32_t s) {
        rng_state_ = (s != 0u) ? s : 0xA511E9B3u;
    }

    const char* name() const override { return "lake"; }

    void render(const Core& core, uint32_t now_ms, Matrix5x5& out) override {
        uint32_t dt_ms = 0;
        if (has_last_ms_) {
            dt_ms = static_cast<uint32_t>(now_ms - last_ms_);
            if (dt_ms > 500u) {
                dt_ms = 500u;
            }
        }
        last_ms_ = now_ms;
        has_last_ms_ = true;

        const uint8_t rot = core.rotation();
        const bool quiet = core.quiet();

        // Start from pitch black; background glows only when average load >= 50%.
        out.clear();

        if (core.identifying()) {
            render_identify(now_ms, rot, out);
            return;
        }

        if (core.state() == State::Monitor) {
            render_monitor(core, dt_ms, quiet, rot, out);
        } else {
            render_idle(dt_ms, quiet, rot, out);
        }

        const Overlay& ov = core.overlay();
        if (ov.active) {
            render_overlay(ov, now_ms, quiet, rot, out);
        } else if (core.state() == State::Monitor) {
            const ProgressView prog = read_progress(core);
            if (prog.active) {
                render_progress_row(prog, now_ms, quiet, rot, out);
            }
            const BadgeList badges = read_badges(core);
            if (badges.count > 0u) {
                render_badge_corners(badges, now_ms, quiet, rot, out);
            }
        }
    }

private:
    static constexpr uint8_t MAX_METRICS = 4;
    static constexpr uint8_t IDLE_COUNT = 3;

    struct Particle {
        uint8_t x = 2;
        uint8_t y = 2;
        uint32_t age_ms = 0;
        uint32_t period_ms = 6500;
    };

    uint32_t next_rand() {
        uint32_t x = rng_state_;
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
        rng_state_ = x;
        return x;
    }

    /// Pick a new random cell on the 5x5 grid different from `p`'s old position
    /// and avoiding any cells marked occupied in `occupied_mask`.
    void pop_new_position(Particle& p, uint32_t occupied_mask) {
        const uint8_t old_idx = static_cast<uint8_t>(p.y * Matrix5x5::WIDTH + p.x);
        const uint32_t forbidden = occupied_mask | (1u << old_idx);

        uint8_t free_cells[Matrix5x5::COUNT] = {};
        uint8_t count = 0;
        for (uint8_t idx = 0; idx < Matrix5x5::COUNT; ++idx) {
            if ((forbidden & (1u << idx)) == 0u) {
                free_cells[count++] = idx;
            }
        }
        uint8_t chosen = old_idx;
        if (count > 0) {
            chosen = free_cells[next_rand() % count];
        } else {
            // Fallback: any cell other than old_idx.
            chosen = static_cast<uint8_t>((old_idx + 1u + (next_rand() % (Matrix5x5::COUNT - 1u))) % Matrix5x5::COUNT);
        }
        p.x = chosen % Matrix5x5::WIDTH;
        p.y = chosen / Matrix5x5::WIDTH;
    }

    float step_breathe(Particle& p,
                       uint32_t target_period_ms,
                       uint32_t dt_ms,
                       uint32_t occupied_mask) {
        if (target_period_ms < 400u) {
            target_period_ms = 400u;
        }
        // If load jumps upward, shorten the active cycle proportionally so spikes feel instant.
        if (target_period_ms < p.period_ms && p.period_ms > 0u) {
            const float phase = static_cast<float>(p.age_ms) / static_cast<float>(p.period_ms);
            p.period_ms = target_period_ms;
            p.age_ms = static_cast<uint32_t>(phase * static_cast<float>(p.period_ms));
        }

        p.age_ms += dt_ms;
        if (p.age_ms >= p.period_ms) {
            // Completely faded out: pop into a fresh unoccupied position for the next pulse.
            p.age_ms = 0;
            p.period_ms = target_period_ms;
            pop_new_position(p, occupied_mask);
            return 0.0f;
        }

        const float phase = static_cast<float>(p.age_ms) / static_cast<float>(p.period_ms);
        if (phase < 0.30f) {
            return phase / 0.30f;
        }
        if (phase < 0.50f) {
            return 1.0f;
        }
        if (phase < 0.80f) {
            return (0.80f - phase) / 0.30f;
        }
        return 0.0f;
    }

    static uint32_t mask_without(const Particle* list, uint8_t count, uint8_t skip) {
        uint32_t mask = 0;
        for (uint8_t i = 0; i < count; ++i) {
            if (i == skip) continue;
            mask |= 1u << static_cast<uint8_t>(list[i].y * Matrix5x5::WIDTH + list[i].x);
        }
        return mask;
    }

    static void render_water_bg(float gain, uint8_t rot, Matrix5x5& out) {
        if (gain <= 0.0f) {
            return;
        }
        if (gain > 1.0f) {
            gain = 1.0f;
        }
        for (uint8_t y = 0; y < Matrix5x5::HEIGHT; ++y) {
            for (uint8_t x = 0; x < Matrix5x5::WIDTH; ++x) {
                const Rgb base{0, static_cast<uint8_t>(3u + y), static_cast<uint8_t>(9u + x)};
                out.add_xy(x, y, base, rot, gain);
            }
        }
    }

    void render_idle(uint32_t dt_ms, bool quiet, uint8_t rot, Matrix5x5& out) {
        static constexpr Rgb FIREFLY{110, 95, 35};
        for (uint8_t i = 0; i < IDLE_COUNT; ++i) {
            const uint32_t mask = mask_without(idle_, IDLE_COUNT, i);
            const float strength = quiet
                ? 0.45f
                : step_breathe(idle_[i], 6000u + static_cast<uint32_t>(i) * 600u, dt_ms, mask);
            out.add_xy(idle_[i].x, idle_[i].y, FIREFLY, rot, strength);
        }
    }

    static bool parse_percent(const char* s, float& out) {
        if (s == nullptr || s[0] == '\0') {
            return false;
        }
        while (*s == ' ') {
            ++s;
        }
        if (*s < '0' || *s > '9') {
            return false;
        }
        float val = 0.0f;
        while (*s >= '0' && *s <= '9') {
            val = val * 10.0f + static_cast<float>(*s - '0');
            ++s;
        }
        if (*s == '.') {
            ++s;
            float frac = 0.1f;
            while (*s >= '0' && *s <= '9') {
                val += static_cast<float>(*s - '0') * frac;
                frac *= 0.1f;
                ++s;
            }
        }
        if (val < 0.0f) {
            val = 0.0f;
        } else if (val > 100.0f) {
            val = 100.0f;
        }
        out = val;
        return true;
    }

    static uint8_t lerp_u8(uint8_t a, uint8_t b, float t) {
        const float v = static_cast<float>(a) + (static_cast<float>(b) - static_cast<float>(a)) * t;
        if (v <= 0.0f) return 0;
        if (v >= 255.0f) return 255;
        return static_cast<uint8_t>(v + 0.5f);
    }

    static Rgb load_color(float unit) {
        static constexpr Rgb COOL_TEAL{0, 110, 95};
        static constexpr Rgb WARM_GOLD{210, 155, 50};
        static constexpr Rgb AMBER_CRIMSON{245, 70, 22};

        if (unit <= 0.02f) {
            return COOL_TEAL;
        }
        if (unit < 0.55f) {
            const float t = unit / 0.55f;
            return Rgb{
                lerp_u8(COOL_TEAL.r, WARM_GOLD.r, t),
                lerp_u8(COOL_TEAL.g, WARM_GOLD.g, t),
                lerp_u8(COOL_TEAL.b, WARM_GOLD.b, t),
            };
        }
        if (unit < 0.90f) {
            const float t = (unit - 0.55f) / 0.35f;
            return Rgb{
                lerp_u8(WARM_GOLD.r, AMBER_CRIMSON.r, t),
                lerp_u8(WARM_GOLD.g, AMBER_CRIMSON.g, t),
                lerp_u8(WARM_GOLD.b, AMBER_CRIMSON.b, t),
            };
        }
        return AMBER_CRIMSON;
    }

    void render_monitor(const Core& core, uint32_t dt_ms, bool quiet, uint8_t rot, Matrix5x5& out) {
        static constexpr uint8_t ANCHOR_X[MAX_METRICS] = {1, 3, 3, 1};
        static constexpr uint8_t ANCHOR_Y[MAX_METRICS] = {1, 1, 3, 3};
        static const char* const KEYS[MAX_METRICS] = {"sys.cpu", "sys.mem", "sys.disk", "sys.gpu"};

        float values[MAX_METRICS] = {};
        bool present[MAX_METRICS] = {};
        uint8_t count = 0;
        float sum = 0.0f;

        for (uint8_t i = 0; i < MAX_METRICS; ++i) {
            float pct = 0.0f;
            if (parse_percent(core.get(KEYS[i]), pct)) {
                values[i] = pct / 100.0f;
                present[i] = true;
                sum += values[i];
                ++count;
            }
        }

        if (count == 0) {
            render_idle(dt_ms, quiet, rot, out);
            out.add_xy(0, 0, Rgb{15, 35, 80}, rot, 1.0f);
            return;
        }

        // Background driven by average of all active metrics:
        // < 0.50 -> black; 0.50..0.90 -> smooth ramp; > 0.90 -> full water glow.
        if (!quiet) {
            const float avg = sum / static_cast<float>(count);
            if (avg >= 0.50f) {
                const float bg_gain = (avg >= 0.90f) ? 1.0f : ((avg - 0.50f) / 0.40f);
                render_water_bg(bg_gain, rot, out);
            }
        }

        for (uint8_t i = 0; i < MAX_METRICS; ++i) {
            if (!present[i]) {
                continue;
            }
            const float v = values[i];
            const Rgb col = load_color(v);
            const float gain = 0.20f + 0.80f * v;
            if (quiet) {
                out.add_xy(ANCHOR_X[i], ANCHOR_Y[i], col, rot, gain);
            } else {
                const uint32_t period_ms = static_cast<uint32_t>(6500.0f - v * 6000.0f);
                const uint32_t mask = mask_without(metrics_, MAX_METRICS, i);
                const float breath = step_breathe(metrics_[i], period_ms, dt_ms, mask);
                out.add_xy(metrics_[i].x, metrics_[i].y, col, rot, breath * gain);
            }
        }
    }

    static Rgb level_color(Level level) {
        switch (level) {
            case Level::Info:
                return Rgb{0, 150, 255};
            case Level::Ok:
                return Rgb{0, 220, 140};
            case Level::Warn:
                return Rgb{248, 160, 20};
            case Level::Error:
                return Rgb{255, 30, 15};
        }
        return Rgb{0, 150, 255};
    }

    static void render_overlay(const Overlay& ov,
                               uint32_t now_ms,
                               bool quiet,
                               uint8_t rot,
                               Matrix5x5& out) {
        const Rgb color = level_color(ov.level);

        if (quiet) {
            for (uint8_t y = 0; y < Matrix5x5::HEIGHT; ++y) {
                for (uint8_t x = 0; x < Matrix5x5::WIDTH; ++x) {
                    const float dx = static_cast<float>(x) - 2.0f;
                    const float dy = static_cast<float>(y) - 2.0f;
                    const float dist = std::sqrt(dx * dx + dy * dy);
                    if (dist >= 0.9f && dist <= 1.5f) {
                        out.add_xy(x, y, color, rot, 0.55f);
                    }
                }
            }
            return;
        }

        const uint32_t age_ms = static_cast<uint32_t>(now_ms - ov.start_ms);
        if (age_ms >= OVERLAY_MS) {
            return;
        }

        static constexpr uint32_t RIPPLE_PERIOD_MS = 1500u;
        const float progress = static_cast<float>(age_ms % RIPPLE_PERIOD_MS) /
                               static_cast<float>(RIPPLE_PERIOD_MS);
        const float radius = progress * 3.2f;
        const float cycle_fade = 1.0f - progress * 0.65f;
        const float life_fade = (age_ms > 5000u)
            ? static_cast<float>(OVERLAY_MS - age_ms) / 1000.0f
            : 1.0f;

        for (uint8_t y = 0; y < Matrix5x5::HEIGHT; ++y) {
            for (uint8_t x = 0; x < Matrix5x5::WIDTH; ++x) {
                const float dx = static_cast<float>(x) - 2.0f;
                const float dy = static_cast<float>(y) - 2.0f;
                const float dist = std::sqrt(dx * dx + dy * dy);
                const float diff = std::fabs(dist - radius);
                if (diff < 0.85f) {
                    const float ring = (1.0f - diff / 0.85f) * cycle_fade * life_fade;
                    out.add_xy(x, y, color, rot, ring);
                }
            }
        }
    }

    static void render_progress_row(const ProgressView& prog,
                                    uint32_t now_ms,
                                    bool quiet,
                                    uint8_t rot,
                                    Matrix5x5& out) {
        static constexpr uint8_t ROW = Matrix5x5::HEIGHT - 1u;
        static constexpr Rgb COL_RUN{40, 216, 208};
        static constexpr Rgb COL_WAIT{255, 148, 38};

        if (prog.waiting && !prog.has_pct) {
            float gain = 0.35f;
            if (!quiet) {
                const float phase = static_cast<float>(now_ms % 1400u) / 1400.0f;
                const float wave = 0.5f - 0.5f * std::cos(phase * 6.2831853f);
                gain = 0.20f + 0.70f * wave;
            }
            for (uint8_t x = 0; x < Matrix5x5::WIDTH; ++x) {
                out.add_xy(x, ROW, COL_WAIT, rot, gain);
            }
            return;
        }

        if (prog.has_pct) {
            const Rgb col = prog.waiting ? COL_WAIT : COL_RUN;
            const float lit = (static_cast<float>(prog.pct) * static_cast<float>(Matrix5x5::WIDTH)) / 100.0f;
            for (uint8_t x = 0; x < Matrix5x5::WIDTH; ++x) {
                const float rem = lit - static_cast<float>(x);
                if (rem <= 0.0f) {
                    continue;
                }
                const float frac = rem >= 1.0f ? 1.0f : rem;
                const float gain = (quiet ? 0.45f : 0.85f) * frac;
                out.add_xy(x, ROW, col, rot, gain);
            }
            return;
        }

        // Indeterminate running: calm cyan-teal Larson scanner across bottom row.
        if (quiet) {
            out.add_xy(2, ROW, COL_RUN, rot, 0.40f);
            return;
        }
        const float cycle = static_cast<float>(now_ms % 1600u) / 1600.0f;
        const float pos = (cycle < 0.5f) ? (cycle * 8.0f) : ((1.0f - cycle) * 8.0f);
        for (uint8_t x = 0; x < Matrix5x5::WIDTH; ++x) {
            const float dist = std::fabs(static_cast<float>(x) - pos);
            if (dist < 1.25f) {
                const float gain = (1.0f - dist / 1.25f) * 0.85f;
                out.add_xy(x, ROW, COL_RUN, rot, gain);
            }
        }
    }

    static Rgb badge_rgb(BadgeId id) {
        const uint32_t c = BADGE_RGB888[static_cast<uint8_t>(id)];
        return Rgb{
            static_cast<uint8_t>((c >> 16) & 0xFFu),
            static_cast<uint8_t>((c >> 8) & 0xFFu),
            static_cast<uint8_t>(c & 0xFFu),
        };
    }

    static void render_badge_corners(const BadgeList& badges,
                                     uint32_t now_ms,
                                     bool quiet,
                                     uint8_t rot,
                                     Matrix5x5& out) {
        if (badges.count == 0u) {
            return;
        }
        auto scale = [](Rgb c, float g) {
            return Rgb{
                static_cast<uint8_t>(static_cast<float>(c.r) * g),
                static_cast<uint8_t>(static_cast<float>(c.g) * g),
                static_cast<uint8_t>(static_cast<float>(c.b) * g),
            };
        };
        auto mix = [](Rgb a, Rgb b, float t) {
            return Rgb{
                lerp_u8(a.r, b.r, t),
                lerp_u8(a.g, b.g, t),
                lerp_u8(a.b, b.b, t),
            };
        };

        float gain = 0.45f;
        if (!quiet) {
            const float phase = static_cast<float>(now_ms % 2600u) / 2600.0f;
            const float wave = 0.5f - 0.5f * std::cos(phase * 6.2831853f);
            gain = 0.45f + 0.50f * wave;
        }

        if (badges.count == 1u) {
            out.set_xy(0, 0, scale(badge_rgb(badges.ids[0]), gain), rot);
            return;
        }
        if (badges.count == 2u || quiet) {
            out.set_xy(0, 0, scale(badge_rgb(badges.ids[0]), gain), rot);
            out.set_xy(4, 0, scale(badge_rgb(badges.ids[1]), gain), rot);
            return;
        }

        // 3+ badges: gently rotate pairs across the two upper corners every 3 s with 400 ms crossfade.
        static constexpr uint32_t PERIOD_MS = 3000u;
        static constexpr uint32_t FADE_MS = 400u;
        const uint32_t step = now_ms / PERIOD_MS;
        const uint32_t rem = now_ms % PERIOD_MS;
        const uint8_t cur0 = static_cast<uint8_t>(step % badges.count);
        const uint8_t cur1 = static_cast<uint8_t>((step + 1u) % badges.count);
        const uint8_t nxt0 = static_cast<uint8_t>((step + 1u) % badges.count);
        const uint8_t nxt1 = static_cast<uint8_t>((step + 2u) % badges.count);

        Rgb col0 = badge_rgb(badges.ids[cur0]);
        Rgb col1 = badge_rgb(badges.ids[cur1]);
        if (rem >= PERIOD_MS - FADE_MS) {
            const float t = static_cast<float>(rem - (PERIOD_MS - FADE_MS)) /
                            static_cast<float>(FADE_MS);
            col0 = mix(col0, badge_rgb(badges.ids[nxt0]), t);
            col1 = mix(col1, badge_rgb(badges.ids[nxt1]), t);
        }
        out.set_xy(0, 0, scale(col0, gain), rot);
        out.set_xy(4, 0, scale(col1, gain), rot);
    }

    static void render_identify(uint32_t now_ms, uint8_t rot, Matrix5x5& out) {
        if (((now_ms / 250u) % 2u) != 0u) {
            return;
        }
        static constexpr Rgb TIP_GOLD{255, 220, 140};
        static constexpr Rgb CENTER_WHITE{255, 255, 240};
        out.set_xy(2, 0, TIP_GOLD, rot);
        out.set_xy(0, 2, TIP_GOLD, rot);
        out.set_xy(2, 2, CENTER_WHITE, rot);
        out.set_xy(4, 2, TIP_GOLD, rot);
        out.set_xy(2, 4, TIP_GOLD, rot);
    }

    Particle idle_[IDLE_COUNT] = {};
    Particle metrics_[MAX_METRICS] = {};
    uint32_t last_ms_ = 0;
    bool has_last_ms_ = false;
    uint32_t rng_state_ = 0xA511E9B3u;
};

} // namespace suzu
