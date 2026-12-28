#include <Arduino.h>
#include <Adafruit_GFX.h>
#include <Adafruit_ST7789.h>
#include <SPI.h>
#include <esp_bt.h>

#include <cstdint>
#include <cstdio>
#include <cstring>
#include <memory>

#include "face_aurora.hpp"
#include "face_focus.hpp"
#include "face_spark.hpp"
#include "suzu_core.hpp"
#include "tdisplay_ui.hpp"

namespace {

inline constexpr uint8_t PIN_BL       = 4;
inline constexpr uint8_t PIN_CS       = 5;
inline constexpr uint8_t PIN_DC       = 16;
inline constexpr uint8_t PIN_SCK      = 18;
inline constexpr uint8_t PIN_MOSI     = 19;
inline constexpr uint8_t PIN_RST      = 23;
inline constexpr uint8_t PIN_BTN_ROT  = 0;  // Right/bottom button (active LOW, internal pull-up)
inline constexpr uint8_t PIN_BTN_FACE = 35; // Left/top button (active LOW, input-only with external pull-up)

inline constexpr uint8_t DEFAULT_DUTY     = 191; // 75% of 255
inline constexpr uint8_t QUIET_MAX_DUTY   = 51;  // 20% of 255
inline constexpr uint32_t DEBOUNCE_MS      = 35;
inline constexpr uint32_t HUD_DURATION_MS  = 1200;
inline constexpr uint32_t HISTORY_STEP_MS  = 1000;
inline constexpr uint32_t ECHO_SETTLE_MS   = 600;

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

struct DebouncedButton {
    uint8_t pin = 0;
    bool stable_pressed = false;
    bool last_raw = false;
    uint32_t changed_at = 0;

    void init(uint8_t gpio, uint8_t mode) {
        pin = gpio;
        pinMode(pin, mode);
        const bool raw = (digitalRead(pin) == LOW);
        stable_pressed = raw;
        last_raw = raw;
        changed_at = millis();
    }

    /// Returns true once on each debounced press (falling edge).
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

SPIClass spi(VSPI);
Adafruit_ST7789 tft(&spi, PIN_CS, PIN_DC, PIN_RST);
std::unique_ptr<GFXcanvas16> canvas;

suzu::Core core;
suzu::tdisplay::MetricHistory history;
suzu::tdisplay::FaceAurora face_aurora;
suzu::tdisplay::FaceSpark face_spark(&history);
suzu::tdisplay::FaceFocus face_focus;

suzu::tdisplay::Face* const FACES[] = {
    &face_aurora,
    &face_spark,
    &face_focus,
};
inline constexpr size_t FACE_COUNT = sizeof(FACES) / sizeof(FACES[0]);

DebouncedButton btn_rot;
DebouncedButton btn_face;

char chip_id[24] = {};

uint8_t active_rot = 0;        // logical 0..3 -> 0/90/180/270 deg
uint8_t last_host_rot = 0;     // last rotation received from host cfg.rotation
uint8_t applied_st_rot = 0xFF; // last rotation applied to ST7789
uint8_t last_duty = DEFAULT_DUTY;
uint32_t last_btn_rot_ms = 0;
bool has_btn_rot = false;

size_t active_face_idx = 0;
char last_host_face[33] = {};
uint32_t last_btn_face_ms = 0;
bool has_btn_face = false;

char hud_text[20] = {};
uint32_t hud_until_ms = 0;
bool hud_was_visible = false;

bool local_dirty = true;
uint32_t last_draw_ms = 0;
suzu::State last_state = suzu::State::UnnamedIdle;

void format_chip_id() {
    const uint64_t mac = ESP.getEfuseMac();
    const uint8_t b3 = static_cast<uint8_t>((mac >> 24) & 0xFFu);
    const uint8_t b4 = static_cast<uint8_t>((mac >> 32) & 0xFFu);
    const uint8_t b5 = static_cast<uint8_t>((mac >> 40) & 0xFFu);
    std::snprintf(chip_id, sizeof(chip_id), "esp32-%02x%02x%02x", b3, b4, b5);
}

void show_hud(const char* label, uint32_t now) {
    std::snprintf(hud_text, sizeof(hud_text), "%s", label);
    hud_until_ms = now + HUD_DURATION_MS;
    hud_was_visible = true;
    local_dirty = true;
}

bool hud_active(uint32_t now) {
    return hud_text[0] != '\0' && static_cast<int32_t>(hud_until_ms - now) > 0;
}

bool find_face_index(const char* name, size_t& out_idx) {
    if (name == nullptr || name[0] == '\0') {
        return false;
    }
    for (size_t i = 0; i < FACE_COUNT; ++i) {
        if (std::strcmp(FACES[i]->name(), name) == 0) {
            out_idx = i;
            return true;
        }
    }
    return false;
}

void ensure_canvas_for_rotation(uint8_t st_rot) {
    const bool landscape = (st_rot == 1u || st_rot == 3u);
    const int16_t want_w = landscape ? suzu::tdisplay::SCREEN_W : suzu::tdisplay::SCREEN_H;
    const int16_t want_h = landscape ? suzu::tdisplay::SCREEN_H : suzu::tdisplay::SCREEN_W;
    if (!canvas || canvas->width() != want_w || canvas->height() != want_h) {
        canvas.reset();
        canvas = std::make_unique<GFXcanvas16>(want_w, want_h);
    }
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

void sample_history(uint32_t now) {
    const suzu::State st = core.state();
    if (st != suzu::State::Monitor) {
        if (last_state == suzu::State::Monitor) {
            history.clear();
        }
        last_state = st;
        return;
    }
    last_state = st;

    if (history.last_sample_ms != 0 &&
        static_cast<uint32_t>(now - history.last_sample_ms) < HISTORY_STEP_MS) {
        return;
    }
    history.last_sample_ms = now;

    static constexpr const char* KEYS[4] = {
        "sys.cpu",
        "sys.mem",
        "sys.disk",
        "sys.gpu",
    };
    bool any = false;
    for (size_t i = 0; i < 4; ++i) {
        uint8_t pct = 0;
        if (suzu::tdisplay::ui::parse_percent(core.get(KEYS[i]), pct)) {
            history.push(i, pct);
            any = true;
        }
    }
    if (any && active_face_idx == 1u) {
        local_dirty = true;
    }
}

uint32_t render_cadence_ms(const suzu::Core& c) {
    if (c.identifying()) {
        return 250u;
    }
    if (c.quiet()) {
        return 0u;
    }
    uint32_t fastest = 0u;
    auto want = [&](uint32_t ms) {
        if (ms > 0u && (fastest == 0u || ms < fastest)) {
            fastest = ms;
        }
    };

    const suzu::State st = c.state();
    if (st == suzu::State::UnnamedIdle || st == suzu::State::NamedIdle) {
        want(60u);
    }
    if (!c.overlay().active && !has_monitor_metrics(c)) {
        want(60u);
    }
    const suzu::ProgressView prog =
        (st == suzu::State::Monitor && !c.overlay().active)
            ? suzu::read_progress(c)
            : suzu::ProgressView{};
    if (prog.active) {
        want(!prog.has_pct ? 60u : 125u);
    }
    const int16_t cur_w = canvas ? canvas->width() : suzu::tdisplay::SCREEN_W;
    const suzu::BadgeList badges =
        (st == suzu::State::Monitor && !c.overlay().active)
            ? suzu::read_badges(c)
            : suzu::BadgeList{};
    const bool has_pill = c.quiet() || (prog.active && (prog.has_pct || prog.waiting));
    if (badges.count > suzu::tdisplay::ui::header_badge_max_vis(cur_w, has_pill)) {
        want(suzu::tdisplay::ui::BADGE_STEP_MS);
    }
    const int16_t view_px =
        suzu::tdisplay::ui::header_text_view_px(cur_w, has_pill, badges.count);
    const char* host_txt = c.has_host_name() ? c.host_name() : chip_id;
    if (suzu::tdisplay::ui::header_text_pixel_width(host_txt) > view_px ||
        (prog.active && suzu::tdisplay::ui::header_text_pixel_width(prog.label) > view_px)) {
        want(suzu::tdisplay::ui::BADGE_STEP_MS);
    }
    if (!c.overlay().active && suzu::tdisplay::ui::has_hot_metrics(c)) {
        want(125u);
    }
    return fastest;
}

void sync_buttons_and_config(uint32_t now) {
    // 1. Adopt host-driven cfg.rotation changes when they differ from last seen,
    //    ignoring stale echoes during the brief settle window after a physical click.
    const uint8_t host_rot = static_cast<uint8_t>(core.rotation() & 3u);
    if (host_rot != last_host_rot) {
        const bool settling = has_btn_rot &&
                              static_cast<uint32_t>(now - last_btn_rot_ms) < ECHO_SETTLE_MS;
        if (!settling && core.state() == suzu::State::Monitor) {
            last_host_rot = host_rot;
            active_rot = host_rot;
            local_dirty = true;
        }
    }

    // 2. Adopt host-driven cfg.face changes when they differ from last seen.
    const char* host_face = core.face();
    const char* face_str = (host_face != nullptr) ? host_face : "";
    if (std::strcmp(face_str, last_host_face) != 0) {
        const bool settling = has_btn_face &&
                              static_cast<uint32_t>(now - last_btn_face_ms) < ECHO_SETTLE_MS;
        size_t idx = 0;
        if (!settling && core.state() == suzu::State::Monitor &&
            (face_str[0] == '\0' || find_face_index(face_str, idx))) {
            std::snprintf(last_host_face, sizeof(last_host_face), "%s", face_str);
            active_face_idx = idx;
            local_dirty = true;
        }
    }

    // 3. Physical Button 1 (GPIO 0): cycle rotation 0 -> 90 -> 180 -> 270 -> 0
    //    and report upstream so the host persists it in suzu.toml.
    if (btn_rot.poll_pressed(now)) {
        active_rot = static_cast<uint8_t>((active_rot + 1u) & 3u);
        last_host_rot = 0xff; // recheck the final host value after settling
        last_btn_rot_ms = now;
        has_btn_rot = true;
        static constexpr const char* ROT_LABELS[4] = {"ROT 0", "ROT 90", "ROT 180", "ROT 270"};
        show_hud(ROT_LABELS[active_rot], now);
        Serial.printf("cfg rotation %u\n", static_cast<unsigned>(active_rot) * 90u);
    }

    // 4. Physical Button 2 (GPIO 35): cycle face aurora -> spark -> focus -> aurora
    //    and report upstream so the host persists it in suzu.toml.
    if (btn_face.poll_pressed(now)) {
        active_face_idx = (active_face_idx + 1u) % FACE_COUNT;
        last_host_face[0] = '!'; // force a post-settle comparison
        last_host_face[1] = '\0';
        last_btn_face_ms = now;
        has_btn_face = true;
        const char* face_name = FACES[active_face_idx]->name();
        show_hud(face_name, now);
        Serial.printf("cfg face %s\n", face_name);
    }

    // 5. Apply ST7789 orientation & resize canvas if portrait <-> landscape flipped.
    const uint8_t st_rot = static_cast<uint8_t>((active_rot + 1u) & 3u);
    if (st_rot != applied_st_rot) {
        tft.setRotation(st_rot);
        ensure_canvas_for_rotation(st_rot);
        applied_st_rot = st_rot;
        local_dirty = true;
    }

    // 6. Backlight PWM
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

    // 7. Clear HUD pill cleanly when its timer expires.
    if (hud_was_visible && !hud_active(now)) {
        hud_text[0] = '\0';
        hud_was_visible = false;
        local_dirty = true;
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

    btn_rot.init(PIN_BTN_ROT, INPUT_PULLUP);
    btn_face.init(PIN_BTN_FACE, INPUT);

    spi.begin(PIN_SCK, -1, PIN_MOSI, PIN_CS);
    tft.init(135, 240);
    tft.setSPISpeed(40000000);

    core.reset(millis());
    sync_buttons_and_config(millis());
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
        Serial.printf("hi %s esp32-tdisplay 0.1.11" SUZU_WIRE_CAPS " faces=aurora,spark,focus\n", chip_id);
    }

    sample_history(now);
    sync_buttons_and_config(now);

    const bool dirty = core.consume_dirty() || local_dirty;
    local_dirty = false;
    const uint32_t cadence = render_cadence_ms(core);
    const bool due = (cadence > 0u) && (static_cast<uint32_t>(now - last_draw_ms) >= cadence);

    if ((dirty || due) && canvas && canvas->getBuffer() != nullptr) {
        FACES[active_face_idx]->render(*canvas, core, chip_id, now);
        if (hud_active(now)) {
            suzu::tdisplay::ui::render_hud_badge(*canvas, hud_text);
        }
        tft.drawRGBBitmap(0, 0, canvas->getBuffer(), canvas->width(), canvas->height());
        last_draw_ms = now;
    }

    delay(5);
}
