/* Host unit tests for the knob lock (Pedal Lock, fw/pedal_ui.c; v1.3.70 chadt927, v1.3.74 knobs
 * only), built with the host gcc:
 *   sh fw/tests/run_host_tests.sh
 * With the lock on, the 4 knobs do nothing and a turned knob blinks the lights red; ALT and the
 * footswitch work as usual. Holding ALT 3 s with nothing else touched turns it on or off (reported
 * to OpenRig, saved). Every change shows: red on, green off, red at a locked power-up. Unlocked, the
 * knobs act from where they are. */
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
static uint8_t g_led[4];
void board_led_color_idx(int led, uint8_t c) { if (led >= 0 && led < 4) g_led[led] = c; }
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

static int g_knob_calls, g_saves, g_lock_reports, g_last_lock_report = -1;
static void h_cc(uint8_t cc, uint8_t v) {
    if (cc == PARAM_PEDAL_LOCK) { g_lock_reports++; g_last_lock_report = v; }
}
static void h_none(void) {}
static void h_slot(int s) { (void)s; }
static void h_knob(dsp_state_t *st, uint8_t k, float p, int f) { (void)st; (void)k; (void)p; (void)f; g_knob_calls++; }
static float h_pos(const dsp_state_t *st, uint8_t k) { (void)st; (void)k; return 0.5f; }
static uint8_t h_save(void) { g_saves++; return 1u; }
static int h_ready(void) { return 0; }
static void h_autosave(void) {}

/* ---- helpers -------------------------------------------------------------------------- */
static int g_failed;
#define CHECK(cond) do { if (!(cond)) { printf("  FAIL %s:%d  %s\n", __FILE__, __LINE__, #cond); g_failed = 1; } } while (0)

static board_controls_t g_ctrl;
static uint32_t g_tick;
static void run(uint32_t ticks) { for (uint32_t k = 0; k < ticks; k++) pedal_ui_tick(&g_ctrl, ++g_tick, 0); }
static void tap_alt(void) { g_ctrl.alt_pressed = 1; run(8); g_ctrl.alt_pressed = 0; run(80); }
static void tap_stomp(void) { g_ctrl.stomp_pressed = 1; run(8); g_ctrl.stomp_pressed = 0; run(80); }
static void turn_bass(float to) { for (int k = 0; k < 20; k++) { g_ctrl.bass += (to - g_ctrl.bass) / 4.0f; run(1); } g_ctrl.bass = to; run(5); }
static int all_red(void) { return g_led[0] == 2u && g_led[1] == 2u && g_led[2] == 2u && g_led[3] == 2u; }
/* The lights blinked `colour` within the next `ticks` */
static int blinks(uint8_t colour, uint32_t ticks) {
    for (uint32_t k = 0; k < ticks; k++) {
        run(1);
        if (g_led[0] == colour && g_led[1] == colour && g_led[2] == colour && g_led[3] == colour) return 1;
    }
    return 0;
}

static void reset(uint8_t stomp_mode, uint8_t lock) {
    memset(&g_st, 0, sizeof g_st);
    memset(&g_ctrl, 0, sizeof g_ctrl);
    memset(g_led, 7, sizeof g_led);
    g_ctrl.bass = g_ctrl.mid = g_ctrl.treble = g_ctrl.volume = 0.5f;
    g_st.stomp_mode = stomp_mode;
    g_st.pedal_lock = lock;
    g_knob_calls = g_saves = g_lock_reports = 0;
    g_last_lock_report = -1;
    g_tick = 1000u;
    pedal_ui_host_t h = { h_cc, h_none, h_none, h_slot, h_none, h_none, h_knob, h_pos, h_save, h_ready, h_autosave, h_none, h_none, h_none };
    pedal_ui_init(&h, &g_ctrl);
    run(100);
    g_lock_cue = 0u;
}

/* ---- tests ---------------------------------------------------------------------------- */
static void unlocked_the_controls_work_as_before(void) {
    printf("unlocked_the_controls_work_as_before\n");
    reset(1u, 0u); /* Stomp Bypass: a tap bypasses */
    turn_bass(0.9f);
    CHECK(g_knob_calls > 0);
    tap_alt();
    CHECK(g_st.alt_layer == 1u);
    tap_stomp();
    CHECK(g_st.bypass == 1u);
}

static void locked_only_the_knobs_do_nothing(void) {
    printf("locked_only_the_knobs_do_nothing\n");
    reset(1u, 1u);
    turn_bass(0.9f);
    CHECK(g_knob_calls == 0);
    CHECK(blinks(2u, 20));          /* turned: red */
    run(60);
    tap_alt();
    CHECK(g_st.alt_layer == 1u);    /* ALT works */
    tap_stomp();
    CHECK(g_st.bypass == 1u);       /* the footswitch works */
    /* ALT + footswitch still changes the footswitch mode */
    g_ctrl.alt_pressed = 1; run(30); tap_stomp(); g_ctrl.alt_pressed = 0; run(20);
    CHECK(g_st.stomp_mode == 2u);
    CHECK(g_st.pedal_lock == 1u);
}

static void holding_alt_3s_locks_reports_and_saves(void) {
    printf("holding_alt_3s_locks_reports_and_saves\n");
    reset(1u, 0u);
    g_ctrl.alt_pressed = 1;
    run(250);
    CHECK(g_st.pedal_lock == 0u);
    run(60);
    CHECK(g_st.pedal_lock == 1u);
    CHECK(g_lock_reports == 1 && g_last_lock_report == 64);
    CHECK(g_saves == 1);
    CHECK(blinks(2u, 20));          /* red */
    run(400);                        /* held on: flips once only */
    CHECK(g_st.pedal_lock == 1u && g_lock_reports == 1);
    g_ctrl.alt_pressed = 0; run(20);
    CHECK(g_st.alt_layer == 0u);    /* letting go isn't a tap */
    turn_bass(0.9f);
    CHECK(g_knob_calls == 0);
}

static void holding_alt_3s_again_unlocks(void) {
    printf("holding_alt_3s_again_unlocks\n");
    reset(1u, 1u);
    g_ctrl.alt_pressed = 1;
    run(310);
    CHECK(g_st.pedal_lock == 0u);
    CHECK(g_lock_reports == 1 && g_last_lock_report == 0);
    CHECK(g_saves == 1);
    CHECK(blinks(0u, 20));          /* green */
    g_ctrl.alt_pressed = 0; run(20);
    CHECK(g_st.alt_layer == 0u);
    turn_bass(0.9f);
    CHECK(g_knob_calls > 0);
}

static void a_shorter_hold_does_not_toggle(void) {
    printf("a_shorter_hold_does_not_toggle\n");
    reset(0u, 0u);
    for (int k = 0; k < 4; k++) { g_ctrl.alt_pressed = 1; run(280); g_ctrl.alt_pressed = 0; run(30); }
    CHECK(g_st.pedal_lock == 0u);
    CHECK(g_lock_reports == 0 && g_saves == 0);
}

static void a_hold_that_changes_the_footswitch_mode_does_not_toggle(void) {
    printf("a_hold_that_changes_the_footswitch_mode_does_not_toggle\n");
    reset(1u, 0u);
    g_ctrl.alt_pressed = 1; run(30); tap_stomp(); run(400); g_ctrl.alt_pressed = 0; run(20);
    CHECK(g_st.stomp_mode == 2u);
    CHECK(g_st.pedal_lock == 0u && g_lock_reports == 0);
}

static void a_hold_with_a_knob_turned_does_not_toggle(void) {
    printf("a_hold_with_a_knob_turned_does_not_toggle\n");
    reset(0u, 0u);
    g_ctrl.alt_pressed = 1; run(30); turn_bass(0.9f); run(400); g_ctrl.alt_pressed = 0; run(20);
    CHECK(g_st.pedal_lock == 0u && g_lock_reports == 0);
    /* locked: turning a knob while holding ALT doesn't unlock either */
    reset(0u, 1u);
    g_ctrl.alt_pressed = 1; run(30); turn_bass(0.1f); run(400); g_ctrl.alt_pressed = 0; run(20);
    CHECK(g_st.pedal_lock == 1u && g_lock_reports == 0);
}

static void knobs_act_from_where_they_are_after_unlocking(void) {
    printf("knobs_act_from_where_they_are_after_unlocking\n");
    reset(0u, 1u);
    turn_bass(0.1f);                 /* moved while locked */
    CHECK(g_knob_calls == 0);
    g_st.pedal_lock = 0u;            /* unlocked by OpenRig or MIDI */
    run(5);
    CHECK(g_knob_calls == 0);        /* no jump from the old position */
    turn_bass(0.4f);
    CHECK(g_knob_calls > 0);
}

static void a_lock_change_from_midi_shows_on_the_lights(void) {
    printf("a_lock_change_from_midi_shows_on_the_lights\n");
    reset(0u, 0u);
    g_st.pedal_lock = 1u;            /* OpenRig or a mapped MIDI button */
    CHECK(blinks(2u, 20));           /* red */
    run(60);
    g_st.pedal_lock = 0u;
    CHECK(blinks(0u, 20));           /* green */
    CHECK(g_lock_reports == 0 && g_saves == 0); /* a change from outside isn't echoed or saved here */
}

static void powering_up_locked_blinks_red(void) {
    printf("powering_up_locked_blinks_red\n");
    reset(0u, 0u);                   /* the lock as last seen: off, as at power-up */
    pedal_ui_host_t h = { h_cc, h_none, h_none, h_slot, h_none, h_none, h_knob, h_pos, h_save, h_ready, h_autosave, h_none, h_none, h_none };
    g_st.pedal_lock = 1u;            /* read from the saved settings */
    pedal_ui_init(&h, &g_ctrl);
    CHECK(blinks(2u, 20));
    reset(0u, 0u);                   /* unlocked at power-up: no cue */
    pedal_ui_init(&h, &g_ctrl);
    CHECK(!blinks(2u, 60) && !blinks(0u, 60));
}

static void older_values_read_as_the_knob_lock(void) {
    printf("older_values_read_as_the_knob_lock\n");
    CHECK(param_pedal_lock_from_value(0u) == 0u && param_pedal_lock_from_value(42u) == 0u);
    CHECK(param_pedal_lock_from_value(43u) == 1u && param_pedal_lock_from_value(64u) == 1u);
    CHECK(param_pedal_lock_from_value(127u) == 1u); /* v1.3.70-73 "everything" */
    CHECK(param_pedal_lock_value(0u) == 0u && param_pedal_lock_value(1u) == 64u);
}

int main(void) {
    unlocked_the_controls_work_as_before();
    locked_only_the_knobs_do_nothing();
    holding_alt_3s_locks_reports_and_saves();
    holding_alt_3s_again_unlocks();
    a_shorter_hold_does_not_toggle();
    a_hold_that_changes_the_footswitch_mode_does_not_toggle();
    a_hold_with_a_knob_turned_does_not_toggle();
    knobs_act_from_where_they_are_after_unlocking();
    a_lock_change_from_midi_shows_on_the_lights();
    powering_up_locked_blinks_red();
    older_values_read_as_the_knob_lock();
    printf(g_failed ? "test_pedal_lock: FAILED\n" : "test_pedal_lock: all passed\n");
    return g_failed;
}
