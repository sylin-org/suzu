#pragma once

#include <Adafruit_SSD1306.h>
#include <cstdint>

#include "suzu_core.hpp"

namespace suzu::fw {

/// Abstract OLED face interface so additional faces can be plugged in cleanly.
class Face {
public:
    virtual ~Face() = default;

    /// Canonical face identifier reported in `hi ... faces=<id>`.
    virtual const char* id() const = 0;

    /// Periodic redraw interval in milliseconds for animations/orbit/scroll,
    /// or 0 when static (redraw only on core.consume_dirty()).
    virtual uint32_t cadence_ms(const suzu::Core& core) const = 0;

    /// Render the current state into the display framebuffer (caller calls display.display()).
    virtual void render(Adafruit_SSD1306& display,
                        const suzu::Core& core,
                        const char* chip_id,
                        uint32_t now_ms,
                        uint8_t rotation) const = 0;
};

} // namespace suzu::fw
