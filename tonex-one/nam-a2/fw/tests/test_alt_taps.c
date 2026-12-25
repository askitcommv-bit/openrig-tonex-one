/* Host unit tests for the ALT button's quick taps (fw/pedal_ui.c), built with the host gcc:
 *   sh fw/tests/run_host_tests.sh
 * A tap switches the knob layer (Looper mode: selects the next loop); five quick taps switch
 * auto-save and must leave the layer, and the selected loop, where the first tap found them.
 * Before v1.3.44 five taps in Looper mode left the knobs on the ALT layer. pedal_ui.c is included
 * directly; the board, DSP, tuner, looper and USB calls it makes are stubbed below. */
#include <stdio.h>
#include <string.h>

#include "../pedal_ui.c"

/* ---- stubs ---------------------------------------------------------------------------- */
static dsp_state_t g_st;
dsp_state_t *dsp_state(void) { return &g_st; }
void dsp_set_fx_enable(uint8_t block, uint8_t en) { (void)block; (void)en; }
uint16_t dsp_valid_slot_mask(void) { return 0xFFFFu; }
int dsp_slot_is_valid(int slot) { return slot >= 0 && slot < DSP_NUM_SLOTS; }
void board_led_set(int led, int r, int g, int b) { (void)led; (void)r; (void)g; (void)b; }
void board_led_set_rgb15(int led, uint8_t r, uint8_t g, uint8_t b) { (void)led; (void)r; (void)g; (void)b; }
void board_led_color_idx(int led, uint8_t c) { (void)led; (void)c; }
static tuner_state_t g_tuner;
const tuner_state_t *tuner_state(void) { return &g_tuner; }
void tuner_set_active(int on) { (void)on; }
uint32_t usb_host_midi_generation(void) { return 0u; }

/* The looper's selection: loop 1, 2, 3, all (0..3), as in looper.c */
static uint8_t g_sel;
static int g_alt_begins, g_alt_tone_calls;
static int g_sel_reads;
void looper_select_next(void) { g_sel = (uint8_t)((g_sel + 1u) % 4u); }
uint8_t looper_selected(void) { g_sel_reads++; return g_sel; }
void looper_select(uint8_t i) { g_sel = i; }
void looper_tone_knob(int band, float pos) { (void)band; (void)pos; g_alt_tone_calls++; }
void looper_sel_knob(float pos) { (void)pos; }
/* ALT-held knob gesture (v1.3.46): counts calls; a Bass turn of 0.1 or more "changes a mode" */
static float g_alt_bass0 = -1.0f;
void looper_alt_begin(float bass, float mid) { (void)mid; g_alt_begins++; g_alt_bass0 = bass; }
int looper_alt_turn(int knob, float pos) { return knob == 0 && g_alt_bass0 >= 0.0f && (pos - g_alt_bass0 > 0.1f || g_alt_bass0 - pos > 0.1f); }
void looper_stomp_press(uint32_t tick) { (void)tick; }
void looper_stomp_hold(uint32_t ticks) { (void)ticks; }
void looper_stomp_release(uint32_t ticks) { (void)ticks; }
void looper_stomp_to_tuner(void) {}
void looper_cmd(uint8_t op, uint8_t a, uint8_t b, uint32_t now) { (void)op; (void)a; (void)b; (void)now; }
void looper_stutter_set(int active, uint16_t bpm_x10) { (void)active; (void)bpm_x10; }
void freeze_set_trigger(int pressed) { (void)pressed; }
void looper_send_state(void) {}
void looper_draw_leds(uint32_t tick) { (void)tick; }

static int g_autosave_toggles;
static void h_cc(uint8_t cc, uint8_t v) { (void)cc; (void)v; }
static void h_none(void) {}
static void h_slot(int s) { (void)s; }
static void h_knob(dsp_state_t *st, uint8_t k, float p, int f) { (void)st; (void)k; (void)p; (void)f; }
static float h_pos(const dsp_state_t *st, uint8_t k) { (void)st; (void)k; return 0.5f; }
static uint8_t h_save(void) { return 1u; }
static int h_ready(void) { return 0; }
static void h_autosave(void) { g_autosave_toggles++; }

/* ---- helpers -------------------------------------------------------------------------- */
static int g_failed;
#define CHECK(cond) do { if (!(cond)) { printf("  FAIL %s:%d  %s\n", __FILE__, __LINE__, #cond); g_failed = 1; } } while (0)

static board_controls_t g_ctrl;
static uint32_t g_tick;
static void run(uint32_t ticks) { for (uint32_t k = 0; k < ticks; k++) pedal_ui_tick(&g_ctrl, ++g_tick, 1); }
/* One ALT tap: held 80 ms (a tap is under 0.25 s), then 200 ms until the next (within 0.6 s) */
static void tap_alt(void) { g_ctrl.alt_pressed = 1; run(8); g_ctrl.alt_pressed = 0; run(20); }

static void reset(uint8_t mode, uint8_t layer, uint8_t sel) {
    memset(&g_st, 0, sizeof g_st);
    memset(&g_ctrl, 0, sizeof g_ctrl);
    g_ctrl.bass = g_ctrl.mid = g_ctrl.treble = g_ctrl.volume = 0.5f;
    g_st.stomp_mode = mode;
    g_st.alt_layer = layer;
    g_sel = sel;
    g_sel_reads = 0;
    g_autosave_toggles = 0;
    g_tick = 1000u;
    pedal_ui_host_t h = { h_cc, h_none, h_none, h_slot, h_none, h_none, h_knob, h_pos, h_save, h_ready, h_autosave, h_none, h_none, h_none };
    pedal_ui_init(&h, &g_ctrl);
    run(100); /* past the first tick and any stale tap window */
}

/* ---- tests ---------------------------------------------------------------------------- */
static void one_tap_switches_the_layer(void) {
    printf("one_tap_switches_the_layer\n");
    reset(0u, 0u, 0u);
    tap_alt();
    CHECK(g_st.alt_layer == 1u);
    run(100);
    tap_alt();
    CHECK(g_st.alt_layer == 0u);
    CHECK(g_autosave_toggles == 0);
}

static void five_taps_switch_auto_save_and_keep_the_layer(void) {
    printf("five_taps_switch_auto_save_and_keep_the_layer\n");
    for (uint8_t mode = 0u; mode < 5u; mode++) {
        if (mode == 3u) continue; /* Looper: below */
        for (uint8_t layer = 0u; layer < 2u; layer++) {
            reset(mode, layer, 0u);
            for (int k = 0; k < 5; k++) tap_alt();
            CHECK(g_autosave_toggles == 1);
            CHECK(g_st.alt_layer == layer);
            CHECK(g_sel_reads == 0); /* the looper (SDRAM code) is left alone outside Looper mode */
        }
    }
}

static void five_taps_in_looper_mode_keep_the_layer_and_the_loop(void) {
    printf("five_taps_in_looper_mode_keep_the_layer_and_the_loop\n");
    for (uint8_t sel = 0u; sel < 4u; sel++) {
        reset(3u, 0u, sel);
        for (int k = 0; k < 5; k++) tap_alt();
        CHECK(g_autosave_toggles == 1);
        CHECK(g_st.alt_layer == 0u); /* v1.3.43 left it on 1: the knobs on the ALT layer */
        CHECK(g_sel == sel);         /* v1.3.43 left the loop after it selected */
    }
}

static void a_tap_in_looper_mode_selects_the_next_loop(void) {
    printf("a_tap_in_looper_mode_selects_the_next_loop\n");
    reset(3u, 0u, 0u);
    tap_alt();
    CHECK(g_sel == 1u);
    CHECK(g_st.alt_layer == 0u);
    run(100);
    tap_alt();
    CHECK(g_sel == 2u);
    CHECK(g_autosave_toggles == 0);
}

static void slow_taps_are_not_a_run(void) {
    printf("slow_taps_are_not_a_run\n");
    reset(0u, 0u, 0u);
    for (int k = 0; k < 5; k++) { tap_alt(); run(60); } /* 0.8 s apart */
    CHECK(g_autosave_toggles == 0);
    CHECK(g_st.alt_layer == 1u); /* five plain taps */
}

static void alt_held_knob_turn_in_looper_mode_is_not_a_tap(void) {
    printf("alt_held_knob_turn_in_looper_mode_is_not_a_tap\n");
    reset(3u, 0u, 0u);
    g_alt_begins = g_alt_tone_calls = 0;
    g_ctrl.alt_pressed = 1; run(3);
    CHECK(g_alt_begins == 1);
    g_ctrl.bass = 0.3f; run(3);                 /* Bass turned back while ALT is held */
    g_ctrl.alt_pressed = 0; run(20);
    CHECK(g_sel == 0u);                         /* the release didn't select the next loop */
    CHECK(g_alt_tone_calls == 0);               /* and the knob didn't set the tone */
    run(10);
    CHECK(g_alt_tone_calls == 0);               /* nor right after ALT */
    tap_alt();
    CHECK(g_sel == 1u);                         /* a plain tap still selects */
}

/* ALT held, Bass flicked back and ALT let go on the very next tick: the flip counts, the release
 * is not also a tap (it used to select the next loop, so the knobs then set another loop). */
static void quick_alt_flick_is_not_a_tap(void) {
    printf("quick_alt_flick_is_not_a_tap\n");
    reset(3u, 0u, 0u);
    g_ctrl.bass = 0.5f;
    g_ctrl.alt_pressed = 1; run(3);
    g_ctrl.bass = 0.3f; run(1);                 /* the turn flips the mode on this tick */
    g_ctrl.alt_pressed = 0; run(20);            /* and ALT is up on the next */
    CHECK(g_sel == 0u);
}

static void a_hold_is_not_a_tap(void) {
    printf("a_hold_is_not_a_tap\n");
    reset(0u, 0u, 0u);
    g_ctrl.alt_pressed = 1; run(40); g_ctrl.alt_pressed = 0; run(20); /* 0.4 s: shows the mode */
    CHECK(g_st.alt_layer == 0u);
}

int main(void) {
    one_tap_switches_the_layer();
    alt_held_knob_turn_in_looper_mode_is_not_a_tap();
    five_taps_switch_auto_save_and_keep_the_layer();
    five_taps_in_looper_mode_keep_the_layer_and_the_loop();
    a_tap_in_looper_mode_selects_the_next_loop();
    slow_taps_are_not_a_run();
    a_hold_is_not_a_tap();
    quick_alt_flick_is_not_a_tap();
    if (g_failed) { printf("test_alt_taps: FAILED\n"); return 1; }
    printf("test_alt_taps: all passed\n");
    return 0;
}
