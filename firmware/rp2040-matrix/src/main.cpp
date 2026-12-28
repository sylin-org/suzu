#include <Arduino.h>
#include <Adafruit_NeoPixel.h>

#include <cstdint>
#include <cstring>

#include "face_lake.hpp"
#include "suzu_core.hpp"

namespace {

constexpr uint8_t MATRIX_PIN = 16;
constexpr uint8_t MATRIX_COUNT = suzu::Matrix5x5::COUNT;
constexpr uint32_t RENDER_INTERVAL_MS = 50;
constexpr uint8_t DEFAULT_BRIGHTNESS = 76;     // ~30% of 255
constexpr uint8_t QUIET_MAX_BRIGHTNESS = 38;   // ~15% of 255

constexpr const char* BOARD_ID = "rp2040-matrix";
constexpr const char* FW_VERSION = "0.1.3";

Adafruit_NeoPixel g_pixels(MATRIX_COUNT, MATRIX_PIN, NEO_RGB + NEO_KHZ800);
suzu::Core g_core;
suzu::FaceLake g_face;
suzu::Matrix5x5 g_frame;

char g_chip_id[24] = "rp2040-00000000";
uint32_t g_last_render_ms = 0;

char ascii_lower(char c) {
    if (c >= 'A' && c <= 'Z') {
        return static_cast<char>(c - 'A' + 'a');
    }
    return c;
}

void init_chip_id() {
    const char* raw = rp2040.getChipID();
    if (raw == nullptr || raw[0] == '\0') {
        return;
    }
    const size_t len = std::strlen(raw);
    const size_t take = len > 8u ? 8u : len;
    const size_t offset = len - take;

    std::memcpy(g_chip_id, "rp2040-", 7);
    for (size_t i = 0; i < take; ++i) {
        g_chip_id[7u + i] = ascii_lower(raw[offset + i]);
    }
    g_chip_id[7u + take] = '\0';

    // FNV-1a hash for per-unit firefly seed.
    uint32_t hash = 2166136261u;
    for (size_t i = 0; g_chip_id[i] != '\0'; ++i) {
        hash ^= static_cast<uint8_t>(g_chip_id[i]);
        hash *= 16777619u;
    }
    g_face.seed(hash);
}

void emit_hi() {
    Serial.print("hi ");
    Serial.print(g_chip_id);
    Serial.print(' ');
    Serial.print(BOARD_ID);
    Serial.print(' ');
    Serial.print(FW_VERSION);
    Serial.print(SUZU_WIRE_CAPS " faces=");
    Serial.print(g_face.name());
    Serial.print('\n');
}

uint8_t effective_brightness(const suzu::Core& core) {
    uint8_t bri = (core.get("cfg.brightness") != nullptr)
        ? core.brightness()
        : DEFAULT_BRIGHTNESS;
    if (core.quiet() && bri > QUIET_MAX_BRIGHTNESS) {
        bri = QUIET_MAX_BRIGHTNESS;
    }
    return bri;
}

void push_frame(const suzu::Matrix5x5& frame, uint8_t bri) {
    for (uint8_t i = 0; i < MATRIX_COUNT; ++i) {
        const suzu::Rgb& px = frame.pixels[i];
        const uint8_t r = static_cast<uint8_t>((static_cast<uint16_t>(px.r) * bri + 127u) / 255u);
        const uint8_t g = static_cast<uint8_t>((static_cast<uint16_t>(px.g) * bri + 127u) / 255u);
        const uint8_t b = static_cast<uint8_t>((static_cast<uint16_t>(px.b) * bri + 127u) / 255u);
        g_pixels.setPixelColor(i, r, g, b);
    }
    g_pixels.show();
}

} // namespace

void setup() {
    Serial.ignoreFlowControl(true);
    Serial.begin(115200);

    g_pixels.begin();
    g_pixels.clear();
    g_pixels.show();

    init_chip_id();

    const uint32_t now = millis();
    g_core.reset(now);
    g_last_render_ms = now - RENDER_INTERVAL_MS;
}

void loop() {
    const uint32_t now = millis();

    while (Serial.available() > 0) {
        const int c = Serial.read();
        if (c < 0) {
            break;
        }
        g_core.feed_byte(static_cast<uint8_t>(c), now);
    }

    if (g_core.consume_boot_requested()) {
        Serial.flush();
        delay(50);
        rp2040.rebootToBootloader();
    }

    if (g_core.tick(now)) {
        emit_hi();
    }

    if (static_cast<uint32_t>(now - g_last_render_ms) >= RENDER_INTERVAL_MS) {
        g_last_render_ms = now;
        (void)g_core.consume_dirty();
        g_face.render(g_core, now, g_frame);
        push_frame(g_frame, effective_brightness(g_core));
    }

    delay(5);
}
