#include <Adafruit_SSD1306.h>
#include <Arduino.h>
#include <ESP8266WiFi.h>
#include <Wire.h>
#include <cstdio>

#include "face_slate.hpp"
#include "suzu_core.hpp"

namespace {

constexpr uint8_t OLED_SDA_PIN = 14;
constexpr uint8_t OLED_SCL_PIN = 12;
constexpr uint8_t PIN_BTN_ROT = 0; // On-board FLASH/PRG button (active LOW, free after boot)
constexpr uint8_t OLED_WIDTH = 128;
constexpr uint8_t OLED_HEIGHT = 64;
constexpr uint32_t I2C_CLOCK_HZ = 400000;

constexpr uint8_t DEFAULT_BRIGHTNESS = 178; // ~70% of 255 when cfg.brightness is unset
constexpr uint8_t QUIET_MAX_BRIGHTNESS = 51; // 20% of 255
constexpr uint32_t DEBOUNCE_MS = 35;
constexpr uint32_t ECHO_SETTLE_MS = 600;

struct DebouncedButton {
    uint8_t pin = 0;
    bool stable_pressed = false;
    bool last_raw = false;
    uint32_t changed_at = 0;

    void init(uint8_t gpio) {
        pin = gpio;
        pinMode(pin, INPUT_PULLUP);
        const bool raw = (digitalRead(pin) == LOW);
        stable_pressed = raw;
        last_raw = raw;
        changed_at = millis();
    }

    bool poll_pressed(uint32_t now) {
        const bool raw = (digitalRead(pin) == LOW);
        if (raw != last_raw) {
            last_raw = raw;
            changed_at = now;
        }
        if (raw != stable_pressed && static_cast<uint32_t>(now - changed_at) >= DEBOUNCE_MS) {
            stable_pressed = raw;
            return stable_pressed;
        }
        return false;
    }
};

Adafruit_SSD1306 g_display(OLED_WIDTH, OLED_HEIGHT, &Wire, -1);
suzu::Core g_core;
suzu::fw::FaceSlate g_slate;
suzu::fw::Face& g_active_face = g_slate;
DebouncedButton g_btn_rot;

char g_chip_id[24] = {};
bool g_oled_ready = false;
bool g_display_on = true;
int16_t g_last_contrast = -1;
bool g_first_frame_drawn = false;
uint32_t g_last_render_ms = 0;

uint8_t g_active_rot = 0;
uint8_t g_last_host_rot = 0;
uint32_t g_last_btn_rot_ms = 0;
bool g_has_btn_rot = false;
bool g_local_dirty = false;

uint8_t probe_ssd1306_addr() {
    Wire.beginTransmission(0x3C);
    if (Wire.endTransmission() == 0) {
        return 0x3C;
    }
    Wire.beginTransmission(0x3D);
    if (Wire.endTransmission() == 0) {
        return 0x3D;
    }
    return 0x3C;
}

void apply_brightness(const suzu::Core& core) {
    uint8_t contrast = (core.get("cfg.brightness") != nullptr)
                           ? core.brightness()
                           : DEFAULT_BRIGHTNESS;
    if (core.quiet() && contrast > QUIET_MAX_BRIGHTNESS) {
        contrast = QUIET_MAX_BRIGHTNESS;
    }

    if (contrast == 0) {
        if (g_display_on) {
            g_display.ssd1306_command(SSD1306_DISPLAYOFF);
            g_display_on = false;
        }
        return;
    }

    if (!g_display_on) {
        g_display.ssd1306_command(SSD1306_DISPLAYON);
        g_display_on = true;
    }
    if (static_cast<int16_t>(contrast) != g_last_contrast) {
        g_display.ssd1306_command(SSD1306_SETCONTRAST);
        g_display.ssd1306_command(contrast);
        g_last_contrast = contrast;
    }
}

void emit_hi() {
    Serial.print("hi ");
    Serial.print(g_chip_id);
    Serial.print(" esp8266-oled 0.1.8" SUZU_WIRE_CAPS " faces=");
    Serial.println(g_active_face.id());
}

void sync_button_and_rotation(uint32_t now) {
    const uint8_t host_rot = static_cast<uint8_t>(g_core.rotation() & 3u);
    if (host_rot != g_last_host_rot) {
        const bool settling = g_has_btn_rot &&
                              static_cast<uint32_t>(now - g_last_btn_rot_ms) < ECHO_SETTLE_MS;
        if (!settling && g_core.state() == suzu::State::Monitor) {
            g_last_host_rot = host_rot;
            g_active_rot = host_rot;
            g_local_dirty = true;
        }
    }

    if (g_btn_rot.poll_pressed(now)) {
        g_active_rot = static_cast<uint8_t>((g_active_rot + 1u) & 3u);
        g_last_host_rot = 0xff; // recheck the final host value after settling
        g_last_btn_rot_ms = now;
        g_has_btn_rot = true;
        g_local_dirty = true;
        Serial.print("cfg rotation ");
        Serial.println(static_cast<unsigned>(g_active_rot) * 90u);
    }
}

} // namespace

void setup() {
    WiFi.mode(WIFI_OFF);
    WiFi.forceSleepBegin();
    delay(1);

    Serial.begin(115200);
    Serial.setRxBufferSize(512);

    std::snprintf(g_chip_id, sizeof(g_chip_id), "esp8266-%06x",
                  static_cast<unsigned>(ESP.getChipId() & 0xFFFFFFu));

    g_btn_rot.init(PIN_BTN_ROT);

    Wire.begin(OLED_SDA_PIN, OLED_SCL_PIN);
    Wire.setClock(I2C_CLOCK_HZ);

    const uint8_t i2c_addr = probe_ssd1306_addr();
    g_oled_ready = g_display.begin(SSD1306_SWITCHCAPVCC, i2c_addr, false, false);
    if (g_oled_ready) {
        g_display.clearDisplay();
        g_display.display();
    }

    g_core.reset(millis());
}

void loop() {
    const uint32_t now = millis();

    while (Serial.available() > 0) {
        const int b = Serial.read();
        if (b >= 0) {
            g_core.feed_byte(static_cast<uint8_t>(b), now);
        }
    }

    if (g_core.tick(now)) {
        emit_hi();
    }

    sync_button_and_rotation(now);

    if (g_oled_ready) {
        apply_brightness(g_core);

        const uint32_t cadence_ms = g_active_face.cadence_ms(g_core);
        const bool dirty = g_core.consume_dirty() || g_local_dirty;
        g_local_dirty = false;
        const bool due = (cadence_ms > 0) &&
                         (static_cast<uint32_t>(now - g_last_render_ms) >= cadence_ms);

        if (dirty || due || !g_first_frame_drawn) {
            g_active_face.render(g_display, g_core, g_chip_id, now, g_active_rot);
            g_display.display();
            g_last_render_ms = now;
            g_first_frame_drawn = true;
        }
    } else {
        g_core.consume_dirty();
        g_local_dirty = false;
    }

    delay(5);
}
