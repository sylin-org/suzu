#include <Arduino.h>
#include <Adafruit_GFX.h>
#include <Adafruit_ST7789.h>
#include <SPI.h>
#include <esp_bt.h>

#include <cstdint>
#include <cstdio>
#include <cstring>

#include "face_aurora.hpp"
#include "suzu_core.hpp"

namespace {

inline constexpr uint8_t PIN_BL  = 4;
inline constexpr uint8_t PIN_CS  = 5;
inline constexpr uint8_t PIN_DC  = 16;
inline constexpr uint8_t PIN_SCK = 18;
inline constexpr uint8_t PIN_MOSI = 19;
inline constexpr uint8_t PIN_RST = 23;

inline constexpr uint8_t DEFAULT_DUTY = 191; // 75% of 255
inline constexpr uint8_t QUIET_MAX_DUTY = 51; // 20% of 255

#if defined(ESP_ARDUINO_VERSION_MAJOR) && ESP_ARDUINO_VERSION_MAJOR >= 3
void init_backlight_pwm() {
    ledcAttach(PIN_BL, 5000, 8);
}
void set_backlight_duty(uint8_t duty) {
    ledcWrite(PIN_BL, duty);
}
#else
inline constexpr uint8_t BL_CHANNEL = 0;
void init_backlight_pwm() {
    ledcSetup(BL_CHANNEL, 5000, 8);
    ledcAttachPin(PIN_BL, BL_CHANNEL);
}
void set_backlight_duty(uint8_t duty) {
    ledcWrite(BL_CHANNEL, duty);
}
#endif

SPIClass spi(VSPI);
Adafruit_ST7789 tft(&spi, PIN_CS, PIN_DC, PIN_RST);
GFXcanvas16 canvas(suzu::tdisplay::SCREEN_W, suzu::tdisplay::SCREEN_H);

suzu::Core core;
suzu::tdisplay::FaceAurora face_aurora;
char chip_id[24] = {};

uint8_t last_rot = 1;
uint8_t last_duty = DEFAULT_DUTY;
uint32_t last_draw_ms = 0;

void format_chip_id() {
    const uint64_t mac = ESP.getEfuseMac();
    const uint8_t b3 = static_cast<uint8_t>((mac >> 24) & 0xFFu);
    const uint8_t b4 = static_cast<uint8_t>((mac >> 32) & 0xFFu);
    const uint8_t b5 = static_cast<uint8_t>((mac >> 40) & 0xFFu);
    std::snprintf(chip_id, sizeof(chip_id), "esp32-%02x%02x%02x", b3, b4, b5);
}

bool has_monitor_metrics(const suzu::Core& c) {
    static constexpr const char* KEYS[4] = {
        "sys.cpu",
        "sys.mem",
        "sys.disk",
        "sys.gpu",
    };
    for (const char* k : KEYS) {
        const char* v = c.get(k);
        if (v != nullptr && v[0] != '\0') {
            return true;
        }
    }
    return false;
}

uint32_t render_cadence_ms(const suzu::Core& c) {
    if (c.identifying()) {
        return 250u;
    }
    if (c.quiet()) {
        return 0u;
    }
    const suzu::State st = c.state();
    if (st == suzu::State::UnnamedIdle || st == suzu::State::NamedIdle) {
        return 60u;
    }
    // Monitor mode: animate aurora sky when no sys metrics are present yet,
    // or bounce-scroll when hostname exceeds 30 characters.
    if (!c.overlay().active && !has_monitor_metrics(c)) {
        return 60u;
    }
    if (c.has_host_name() && std::strlen(c.host_name()) > 30u) {
        return 60u;
    }
    return 0u;
}

void sync_hardware_config() {
    const uint8_t st_rot = static_cast<uint8_t>((core.rotation() + 1u) & 3u);
    if (st_rot != last_rot) {
        tft.setRotation(st_rot);
        last_rot = st_rot;
    }

    uint8_t duty = (core.get("cfg.brightness") != nullptr)
                       ? core.brightness()
                       : DEFAULT_DUTY;
    if (core.quiet() && duty > QUIET_MAX_DUTY) {
        duty = QUIET_MAX_DUTY;
    }
    if (duty != last_duty) {
        set_backlight_duty(duty);
        last_duty = duty;
    }
}

} // namespace

void setup() {
    // WiFi is never linked or initialized; explicitly stop and release BT controller.
    btStop();
    esp_bt_mem_release(ESP_BT_MODE_BTDM);

    Serial.begin(115200);
    Serial.setRxBufferSize(1024);
    Serial.println();

    format_chip_id();

    init_backlight_pwm();
    set_backlight_duty(DEFAULT_DUTY);

    spi.begin(PIN_SCK, -1, PIN_MOSI, PIN_CS);
    tft.init(135, 240);
    tft.setSPISpeed(40000000);
    tft.setRotation(last_rot);

    core.reset(millis());
}

void loop() {
    const uint32_t now = millis();

    while (Serial.available() > 0) {
        const int c = Serial.read();
        if (c >= 0) {
            core.feed_byte(static_cast<uint8_t>(c), now);
        }
    }

    if (core.tick(now)) {
        Serial.printf("hi %s esp32-tdisplay 0.1.1 faces=aurora\n", chip_id);
    }

    sync_hardware_config();

    const bool dirty = core.consume_dirty();
    const uint32_t cadence = render_cadence_ms(core);
    const bool due = (cadence > 0u) && (static_cast<uint32_t>(now - last_draw_ms) >= cadence);

    if (dirty || due) {
        face_aurora.render(canvas, core, chip_id, now);
        if (canvas.getBuffer() != nullptr) {
            tft.drawRGBBitmap(0, 0, canvas.getBuffer(),
                              suzu::tdisplay::SCREEN_W, suzu::tdisplay::SCREEN_H);
        }
        last_draw_ms = now;
    }

    delay(5);
}
