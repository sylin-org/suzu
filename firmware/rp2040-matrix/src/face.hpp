#pragma once

#include <cstdint>
#include "suzu_core.hpp"

namespace suzu {

struct Rgb {
    uint8_t r = 0;
    uint8_t g = 0;
    uint8_t b = 0;
};

struct Matrix5x5 {
    static constexpr uint8_t WIDTH = 5;
    static constexpr uint8_t HEIGHT = 5;
    static constexpr uint8_t COUNT = 25;

    Rgb pixels[COUNT] = {};

    void clear(Rgb color = Rgb{0, 0, 0}) {
        for (uint8_t i = 0; i < COUNT; ++i) {
            pixels[i] = color;
        }
    }

    static uint8_t map_index(uint8_t x, uint8_t y, uint8_t rotation) {
        uint8_t rx = x;
        uint8_t ry = y;
        switch (rotation & 3u) {
            case 1:
                rx = static_cast<uint8_t>(WIDTH - 1u - y);
                ry = x;
                break;
            case 2:
                rx = static_cast<uint8_t>(WIDTH - 1u - x);
                ry = static_cast<uint8_t>(HEIGHT - 1u - y);
                break;
            case 3:
                rx = y;
                ry = static_cast<uint8_t>(HEIGHT - 1u - x);
                break;
            default:
                break;
        }
        return static_cast<uint8_t>(ry * WIDTH + rx);
    }

    void set_xy(uint8_t x, uint8_t y, Rgb color, uint8_t rotation) {
        if (x >= WIDTH || y >= HEIGHT) {
            return;
        }
        pixels[map_index(x, y, rotation)] = color;
    }

    void add_xy(uint8_t x, uint8_t y, Rgb color, uint8_t rotation, float scale = 1.0f) {
        if (x >= WIDTH || y >= HEIGHT || scale <= 0.0f) {
            return;
        }
        if (scale > 1.0f) {
            scale = 1.0f;
        }
        const uint8_t idx = map_index(x, y, rotation);
        auto add_chan = [scale](uint8_t base, uint8_t add_val) -> uint8_t {
            const uint16_t delta = static_cast<uint16_t>(static_cast<float>(add_val) * scale + 0.5f);
            const uint16_t sum = static_cast<uint16_t>(base) + delta;
            return sum > 255u ? static_cast<uint8_t>(255) : static_cast<uint8_t>(sum);
        };
        pixels[idx].r = add_chan(pixels[idx].r, color.r);
        pixels[idx].g = add_chan(pixels[idx].g, color.g);
        pixels[idx].b = add_chan(pixels[idx].b, color.b);
    }
};

class Face {
public:
    virtual ~Face() = default;
    virtual const char* name() const = 0;
    virtual void render(const Core& core, uint32_t now_ms, Matrix5x5& out) = 0;
};

} // namespace suzu
