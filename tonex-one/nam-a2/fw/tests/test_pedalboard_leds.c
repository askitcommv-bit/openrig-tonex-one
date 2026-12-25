/* Host unit tests for the Pedalboard mode LEDs (fw/pedal_ui.c), built with the host gcc:
 *   sh fw/tests/run_host_tests.sh
 * From v1.3.45 Bass / Mid / Treble show where the focused block is in the chain: each group of four
 * steps lights Bass, Mid, Treble, then all three, in the group's colour (green 1-4, yellow 5-8,
 * magenta 9-12, blue 13-14), blinking while the block is off. The app draws the same map
 * (pod-midi pb_position_leds, test pb_position_leds_match_the_firmware): keep the tables equal.
 * pedal_ui.c is included directly; the board, DSP, tuner, looper and USB calls are stubbed below. */
#include <stdio.h>
#include <string.h>

#include "../pedal_ui.c"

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

/* The expected map: lit LEDs (bit 0 Bass, 1 Mid, 2 Treble) and colour for chain position `pos` */
static const uint8_t WANT_LIT[14] = { 1, 2, 4, 7, 1, 2, 4, 7, 1, 2, 4, 7, 1, 2 };
static const int WANT_COL[14] = { 0, 0, 0, 0, 3, 3, 3, 3, 5, 5, 5, 5, 1, 1 };

static void reset(void) {
    memset(&g_st, 0, sizeof g_st);
    memset(&g_ctrl, 0, sizeof g_ctrl);
    g_ctrl.bass = g_ctrl.mid = g_ctrl.treble = g_ctrl.volume = 0.5f;
    g_st.stomp_mode = 4u;
    for (uint8_t i = 0; i < FX_NUM_BLOCKS; i++) {
        g_st.chain_order[i] = i;
        g_st.fx[i].enabled = 1u;
    }
    g_tick = 1000u;
    pedal_ui_host_t h = { h_cc, h_none, h_none, h_slot, h_none, h_none, h_knob, h_pos, h_save, h_ready, h_none, h_none, h_none, h_none };
    pedal_ui_init(&h, &g_ctrl);
    run(100);
}

/* The Bass / Mid / Treble LEDs show chain position `pos` lit (or all off when `lit` is 0) */
static int shows(int pos, int lit) {
    for (int i = 0; i < 3; i++) {
        int on = lit && ((WANT_LIT[pos] >> i) & 1);
        if (g_led[i] != (on ? WANT_COL[pos] : -1)) return 0;
    }
    return 1;
}

/* ---- tests ---------------------------------------------------------------------------- */
static void the_map_counts_in_fours_by_colour(void) {
    printf("the_map_counts_in_fours_by_colour\n");
    for (uint8_t pos = 0; pos < FX_NUM_BLOCKS; pos++) {
        uint8_t col = 99u;
        CHECK(pb_position_leds(pos, &col) == WANT_LIT[pos]);
        CHECK(col == WANT_COL[pos]);
    }
    CHECK(FX_NUM_BLOCKS == 14); /* 3 groups of four + 2: the map above covers every block */
}

static void the_leds_show_the_focused_blocks_place_in_the_chain(void) {
    printf("the_leds_show_the_focused_blocks_place_in_the_chain\n");
    reset();
    for (uint8_t pos = 0; pos < FX_NUM_BLOCKS; pos++) {
        g_st.pb_focus = g_st.chain_order[pos];
        run(1);
        CHECK(shows(pos, 1));
    }
    /* The place in the chain counts, not the block's number */
    reset();
    for (uint8_t i = 0; i < FX_NUM_BLOCKS; i++) g_st.chain_order[i] = (uint8_t)(FX_NUM_BLOCKS - 1u - i);
    g_st.pb_focus = 0u; /* block 0, now last in the chain */
    run(1);
    CHECK(shows(13, 1));
    g_st.pb_focus = 9u; /* 5th in the chain */
    run(1);
    CHECK(shows(4, 1));
}

static void the_leds_blink_while_the_focused_block_is_off(void) {
    printf("the_leds_blink_while_the_focused_block_is_off\n");
    reset();
    g_st.pb_focus = g_st.chain_order[6];
    g_st.fx[g_st.pb_focus].enabled = 0u;
    int lit = 0, dark = 0;
    for (int k = 0; k < 96; k++) {
        run(1);
        if (shows(6, 1)) lit++;
        else if (shows(6, 0)) dark++;
        else CHECK(0); /* never another pattern */
    }
    CHECK(lit > 30 && dark > 30);
    g_st.fx[g_st.pb_focus].enabled = 1u;
    for (int k = 0; k < 48; k++) {
        run(1);
        CHECK(shows(6, 1)); /* steady once it is on */
    }
}

static void a_stomp_tap_moves_the_lights_to_the_next_block(void) {
    printf("a_stomp_tap_moves_the_lights_to_the_next_block\n");
    reset();
    g_st.pb_focus = g_st.chain_order[3];
    run(1);
    CHECK(shows(3, 1));
    g_ctrl.stomp_pressed = 1; run(8); g_ctrl.stomp_pressed = 0; run(40);
    CHECK(g_st.pb_focus == g_st.chain_order[4]);
    CHECK(shows(4, 1)); /* all three green -> Bass yellow */
}

int main(void) {
    the_map_counts_in_fours_by_colour();
    the_leds_show_the_focused_blocks_place_in_the_chain();
    the_leds_blink_while_the_focused_block_is_off();
    a_stomp_tap_moves_the_lights_to_the_next_block();
    if (g_failed) { printf("test_pedalboard_leds: FAILED\n"); return 1; }
    printf("test_pedalboard_leds: all passed\n");
    return 0;
}
