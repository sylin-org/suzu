#pragma once

#include <Adafruit_GFX.h>
#include <cstdint>

#include "suzu_core.hpp"

namespace suzu::tdisplay {

inline constexpr int16_t SCREEN_W = 240;
inline constexpr int16_t SCREEN_H = 135;

/// Abstract display face rendered into a 240x135 RGB565 back-buffer canvas.
class Face {
public:
    virtual ~Face() = default;
    virtual const char* name() const = 0;
    virtual void render(GFXcanvas16& canvas,
                        const suzu::Core& core,
                        const char* chip_id,
                        uint32_t now_ms) = 0;
};

} // namespace suzu::tdisplay
