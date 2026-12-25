/* Host unit tests for the Extended Cycle LEDs (fw/pedal_ui.c), built with the host gcc:
 *   sh fw/tests/run_host_tests.sh
 * ext_led_mode 4 (v1.3.46, "3-light + preset colour on ALT", 4/bank): Bass / Mid / Treble show the
 * step in its bank (A Bass, B Mid, C Treble, D all three) in the bank colour, and ALT always shows
 * the active preset's own colour, so a preset keeps its colour in Extended Cycle. The app draws the
 * same map (views/tonex.rs ext_step_leds, test ext_mode_4_keeps_the_preset_colour_on_alt).
 * pedal_ui.c is included directly; the board, DSP, tuner, looper and USB calls are stubbed below. */
#include <stdio.h>
#include <string.h>

#include "../pedal_ui.c"
#include "../ext_cfg.h"

/* ---- stubs ---------------------------------------------------------------------------- */
static dsp_state_t g_st;
dsp_state_t *dsp_state(void) { return &g_st; }
void dsp_set_fx_enable(uint8_t block, uint8_t en) { if (block < FX_NUM_BLOCKS) g_st.fx[block].enabled = en; }
uint16_t dsp_valid_slot_mask(void) { return 0xFFFFu; }
int dsp_slot_is_valid(int slot) { return slot >= 0 && slot < DSP_NUM_SLOTS; }

/* What each LED shows: -1 off, 0..6 a palette colour, 99 any other colour */
static int g_led[4];
void board_led_set(int led, int r, int g, int b) { g_led[led] = (r || g || b) ? 99 : -1; }
void board_led_set_rgb15(int led, uint8_t r, uint8_t g, uint8_t b) { g_led[led] = (r || g || b) ? 99 : -1; }
void board_led_color_idx(int led, uint8_t c) { g_led[led] = (c & 7u) == 7u ? -1 : (int)(c & 7u); }

static tuner_state_t g_tuner;
const tuner_state_t *tuner_state(void) { return &g_tuner; }
void tuner_set_active(int on) { (void)on; }
uint32_t usb_host_midi_generation(void) { return 0u; }
void looper_select_next(void) {}
uint8_t looper_selected(void) { return 0u; }
void looper_select(uint8_t i) { (void)i; }
void looper_tone_knob(int band, float pos) { (void)band; (void)pos; }
void looper_sel_knob(float pos) { (void)pos; }
void looper_alt_begin(float bass, float mid) { (void)bass; (void)mid; }
int looper_alt_turn(int knob, float pos) { (void)knob; (void)pos; return 0; }
void looper_stomp_press(uint32_t tick) { (void)tick; }
void looper_stomp_hold(uint32_t ticks) { (void)ticks; }
void looper_stomp_release(uint32_t ticks) { (void)ticks; }
void looper_stomp_to_tuner(void) {}
void looper_cmd(uint8_t op, uint8_t a, uint8_t b, uint32_t now) { (void)op; (void)a; (void)b; (void)now; }
void looper_stutter_set(int active, uint16_t bpm_x10) { (void)active; (void)bpm_x10; }
void freeze_set_trigger(int pressed) { (void)pressed; }
void looper_send_state(void) {}
void looper_draw_leds(uint32_t tick) { (void)tick; }

static void h_cc(uint8_t cc, uint8_t v) { (void)cc; (void)v; }
static void h_none(void) {}
static void h_slot(int s) { (void)s; }
static void h_knob(dsp_state_t *st, uint8_t k, float p, int f) { (void)st; (void)k; (void)p; (void)f; }
static float h_pos(const dsp_state_t *st, uint8_t k) { (void)st; (void)k; return 0.5f; }
static uint8_t h_save(void) { return 1u; }
static int h_ready(void) { return 0; }

/* ---- helpers -------------------------------------------------------------------------- */
static int g_failed;
#define CHECK(cond) do { if (!(cond)) { printf("  FAIL %s:%d  %s\n", __FILE__, __LINE__, #cond); g_failed = 1; } } while (0)

static board_controls_t g_ctrl;
static uint32_t g_tick;
static void run(uint32_t ticks) { for (uint32_t k = 0; k < ticks; k++) pedal_ui_tick(&g_ctrl, ++g_tick, 0); }

static void reset(uint8_t led_mode) {
    memset(&g_st, 0, sizeof g_st);
    memset(&g_ctrl, 0, sizeof g_ctrl);
    g_ctrl.bass = g_ctrl.mid = g_ctrl.treble = g_ctrl.volume = 0.5f;
    g_st.stomp_mode = 2u;
    g_st.ext_count = 16u;
    g_st.ext_led_mode = led_mode;
    g_st.ext_bank_colors[0] = 0u; /* green */
    g_st.ext_bank_colors[1] = 3u; /* yellow */
    g_st.ext_bank_colors[2] = 5u; /* magenta */
    g_st.ext_bank_colors[3] = 1u; /* blue */
    g_st.color_idx = 4u;          /* the preset's own colour */
    g_tick = 1000u;
    pedal_ui_host_t h = { h_cc, h_none, h_none, h_slot, h_none, h_none, h_knob, h_pos, h_save, h_ready, h_none, h_none, h_none, h_none };
    pedal_ui_init(&h, &g_ctrl);
    run(100);
}

static void at_step(uint8_t step) { g_st.ext_step = step; run(1); }

static void three_lights_count_the_bank_and_alt_keeps_the_preset_colour(void) {
    printf("three_lights_count_the_bank_and_alt_keeps_the_preset_colour\n");
    static const uint8_t LIT[4] = { 1, 2, 4, 7 };
    static const int BANK_COL[4] = { 0, 3, 5, 1 };
    reset(4u);
    for (uint8_t step = 0; step < 16u; step++) {
        at_step(step);
        uint8_t lit = LIT[step & 3u];
        for (int l = 0; l < 3; l++) CHECK(g_led[l] == (((lit >> l) & 1u) ? BANK_COL[step >> 2] : -1));
        CHECK(g_led[LED_ALT] == 4);
    }
    g_st.color_idx = 6u; /* a new preset: ALT follows it */
    at_step(5u);
    CHECK(g_led[LED_ALT] == 6);
    CHECK(g_led[LED_MID] == 3);
}

static void bypass_turns_every_light_off(void) {
    printf("bypass_turns_every_light_off\n");
    reset(4u);
    g_st.bypass = 1u;
    at_step(2u);
    for (int l = 0; l < 4; l++) CHECK(g_led[l] == -1);
}

static void the_other_modes_are_unchanged(void) {
    printf("the_other_modes_are_unchanged\n");
    reset(1u); /* 1-of-4: step 3 = ALT in the bank colour */
    at_step(3u);
    CHECK(g_led[LED_BASS] == -1 && g_led[LED_MID] == -1 && g_led[LED_TREB] == -1);
    CHECK(g_led[LED_ALT] == 0);
    at_step(6u);
    CHECK(g_led[LED_TREB] == 3 && g_led[LED_ALT] == -1);
}

/* The settings message from the app (SysEx 0x34, ext_cfg.h) keeps mode 4: before the fix the handler
 * masked led_mode to 2 bits and mode 4 arrived as 0 (indicator off). */
static void the_apps_settings_message_keeps_mode_4(void) {
    printf("the_apps_settings_message_keeps_mode_4\n");
    uint8_t p[EXT_CFG_PAYLOAD_LEN] = { 8, 4, 0, 3, 5, 1 };
    for (int i = 0; i < 16; i++) p[6 + i] = (uint8_t)(15 - i);
    ext_cfg_t c = ext_cfg_from_sysex(p);
    CHECK(c.count == 8 && c.led_mode == 4);
    CHECK(ext_led_mode_valid(c.led_mode) == 4);
    CHECK(c.cols[1] == 3 && c.cols[3] == 1);
    CHECK(c.slots[0] == 15 && c.slots[15] == 0);
    for (uint8_t m = 0; m <= 4; m++) {
        p[1] = m;
        CHECK(ext_led_mode_valid(ext_cfg_from_sysex(p).led_mode) == m);
    }
    p[1] = 5;
    CHECK(ext_led_mode_valid(ext_cfg_from_sysex(p).led_mode) == 1); /* unknown modes: the default */
    p[1] = 0x7F;
    CHECK(ext_led_mode_valid(ext_cfg_from_sysex(p).led_mode) == 1);
}

int main(void) {
    the_apps_settings_message_keeps_mode_4();
    three_lights_count_the_bank_and_alt_keeps_the_preset_colour();
    bypass_turns_every_light_off();
    the_other_modes_are_unchanged();
    if (g_failed) { printf("test_ext_cycle_leds: FAILED\n"); return 1; }
    printf("test_ext_cycle_leds: all passed\n");
    return 0;
}
