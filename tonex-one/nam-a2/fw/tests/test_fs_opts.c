/* Host unit tests for footswitch options (fw/fs_opts.h + fw/pedal_ui.c):
 *   - Sanitization of trigger mode, active action, and bank cycle scope
 *   - TONEX Pedal press-trigger state machine (Release, Press Keep Chords 40ms, Press Instant)
 *   - Chord cancellation, quick tap < 40ms, simultaneous edges, tuner dismissal, Looper invariance
 *   - TONEX Pedal active-switch decisions (Toggle Bypass, No Bypass / Un-bypass, Reload Saved)
 *   - ToneX One pedal_ui.c press-trigger (instant tap, no hold/release double-fire, ALT+stomp & Looper intact)
 *   - ToneX One bank-relative Extended Cycle (wrapping inside 15-slot bank, skipping empty slots, LED step) */
#include <stdio.h>
#include <string.h>

#include "../pedal_ui.c"
#include "../ext_cfg.h"

/* ---- stubs for pedal_ui.c ---- */
static dsp_state_t g_st;
dsp_state_t *dsp_state(void) { return &g_st; }
void dsp_set_fx_enable(uint8_t block, uint8_t en) { if (block < FX_NUM_BLOCKS) g_st.fx[block].enabled = en; }
uint16_t dsp_valid_slot_mask(void) { return 0xFFFFu; }

static uint8_t g_slot_valid[DSP_NUM_SLOTS];
int dsp_slot_is_valid(int slot) { return (slot >= 0 && slot < DSP_NUM_SLOTS) ? (int)g_slot_valid[slot] : 0; }

static int g_led[4];
void board_led_set(int led, int r, int g, int b) { g_led[led] = (r || g || b) ? 99 : -1; }
void board_led_set_rgb15(int led, uint8_t r, uint8_t g, uint8_t b) { g_led[led] = (r || g || b) ? 99 : -1; }
void board_led_color_idx(int led, uint8_t c) { g_led[led] = (c & 7u) == 7u ? -1 : (int)(c & 7u); }

static tuner_state_t g_tuner;
const tuner_state_t *tuner_state(void) { return &g_tuner; }
void tuner_set_active(int on) { g_tuner.active = (uint8_t)(on ? 1u : 0u); }
uint32_t usb_host_midi_generation(void) { return 0u; }

static int g_looper_presses;
static int g_looper_releases;
void looper_select_next(void) {}
uint8_t looper_selected(void) { return 0u; }
void looper_select(uint8_t i) { (void)i; }
void looper_tone_knob(int band, float pos) { (void)band; (void)pos; }
void looper_sel_knob(float pos) { (void)pos; }
void looper_alt_begin(float bass, float mid) { (void)bass; (void)mid; }
int looper_alt_turn(int knob, float pos) { (void)knob; (void)pos; return 0; }
void looper_stomp_press(uint32_t tick) { (void)tick; g_looper_presses++; }
void looper_stomp_hold(uint32_t ticks) { (void)ticks; }
void looper_stomp_release(uint32_t ticks) { (void)ticks; g_looper_releases++; }
void looper_stomp_to_tuner(void) {}
void looper_cmd(uint8_t op, uint8_t a, uint8_t b, uint32_t now) { (void)op; (void)a; (void)b; (void)now; }
void looper_stutter_set(int active, uint16_t bpm_x10) { (void)active; (void)bpm_x10; }
void freeze_set_trigger(int pressed) { (void)pressed; }
void looper_send_state(void) {}
void looper_draw_leds(uint32_t tick) { (void)tick; }

static int g_select_count;
static int g_last_selected_slot;
static int g_next_valid_count;
static int g_tap_tempo_count;
static uint8_t g_last_param_id;
static uint8_t g_last_param_val;

static void h_param(uint8_t p, uint8_t v) { g_last_param_id = p; g_last_param_val = v; }
static void h_none(void) {}
static void h_slot(int s) { g_select_count++; g_last_selected_slot = s; g_st.active_slot = (uint8_t)s; }
static void h_next(void) { g_next_valid_count++; }
static void h_knob(dsp_state_t *st, uint8_t k, float p, int f) { (void)st; (void)k; (void)p; (void)f; }
static float h_knob_cur(const dsp_state_t *st, uint8_t k) { (void)st; (void)k; return 0.5f; }
static uint8_t h_save(void) { return 1u; }
static int h_ready(void) { return 0; }
static void h_tap(void) { g_tap_tempo_count++; }

/* ---- test harness ---- */
static int g_failed;
#define CHECK(cond) do { if (!(cond)) { printf("  FAIL %s:%d  %s\n", __FILE__, __LINE__, #cond); g_failed = 1; } } while (0)

static board_controls_t g_ctrl;
static uint32_t g_tick;

static void ui_run(uint32_t ticks) {
    for (uint32_t k = 0u; k < ticks; k++) pedal_ui_tick(&g_ctrl, ++g_tick, 0);
}

static void ui_reset(void) {
    memset(&g_st, 0, sizeof g_st);
    memset(&g_ctrl, 0, sizeof g_ctrl);
    memset(&g_tuner, 0, sizeof g_tuner);
    memset(g_slot_valid, 1, sizeof g_slot_valid);
    g_ctrl.bass = g_ctrl.mid = g_ctrl.treble = g_ctrl.volume = 0.5f;
    g_st.fs_mode_mask = 0x1Fu;
    for (uint8_t i = 0u; i < 5u; i++) g_st.fs_mode_order[i] = i;
    g_st.ab_slot_a = 0u;
    g_st.ab_slot_b = 1u;
    g_st.ext_count = 4u;
    for (uint8_t i = 0u; i < 16u; i++) g_st.ext_slots[i] = i;
    g_st.ext_led_mode = 1u;
    g_st.ext_bank_colors[0] = 0u;
    g_st.ext_bank_colors[1] = 2u;
    g_st.ext_bank_colors[2] = 1u;
    g_st.ext_bank_colors[3] = 3u;
    g_st.tuner_hold_en = 1u;
    g_st.stomp_hold_action = 4u; /* Tap Tempo at 250ms */
    g_select_count = 0;
    g_last_selected_slot = -1;
    g_next_valid_count = 0;
    g_tap_tempo_count = 0;
    g_looper_presses = 0;
    g_looper_releases = 0;
    g_last_param_id = 0u;
    g_last_param_val = 0u;
    g_tick = 1000u;
    pedal_ui_host_t h = {
        .send_param_report            = h_param,
        .send_tuner_sysex             = h_none,
        .send_fx_state_reply          = h_none,
        .select_slot_and_notify       = h_slot,
        .select_next_valid_slot       = h_next,
        .select_prev_valid_slot       = h_none,
        .knob_turned                  = h_knob,
        .knob_current_pos             = h_knob_cur,
        .persist_save_header_settings = h_save,
        .controller_ready             = h_ready,
        .autosave_toggle_on_pedal     = h_none,
        .autosave_chase_draw          = h_none,
        .send_looper_state            = h_none,
        .tap_tempo                    = h_tap,
        .reload_slot_and_notify       = h_slot,
    };
    pedal_ui_init(&h, &g_ctrl);
    ui_run(5u);
}

static void test_sanitizers_and_decisions(void) {
    printf("test_sanitizers_and_decisions\n");
    CHECK(fs_trigger_mode_sanitize(0u) == FS_TRIG_RELEASE);
    CHECK(fs_trigger_mode_sanitize(1u) == FS_TRIG_PRESS_CHORD);
    CHECK(fs_trigger_mode_sanitize(2u) == FS_TRIG_PRESS_INSTANT);
    CHECK(fs_trigger_mode_sanitize(3u) == FS_TRIG_RELEASE);
    CHECK(fs_trigger_mode_sanitize(0x7Fu) == FS_TRIG_RELEASE);

    CHECK(fs_active_action_sanitize(0u) == FS_ACTIVE_BYPASS);
    CHECK(fs_active_action_sanitize(1u) == FS_ACTIVE_NO_BYPASS);
    CHECK(fs_active_action_sanitize(2u) == FS_ACTIVE_RELOAD);
    CHECK(fs_active_action_sanitize(3u) == FS_ACTIVE_BYPASS);

    CHECK(fs_cycle_bank_sanitize(0u) == FS_CYCLE_CUSTOM);
    CHECK(fs_cycle_bank_sanitize(1u) == FS_CYCLE_CURRENT_BANK);
    CHECK(fs_cycle_bank_sanitize(2u) == 2u);
    CHECK(fs_cycle_bank_sanitize(4u) == 4u);
    CHECK(fs_cycle_bank_sanitize(14u) == 14u);
    CHECK(fs_cycle_bank_sanitize(15u) == FS_CYCLE_CURRENT_BANK);
    CHECK(fs_cycle_bank_sanitize(16u) == FS_CYCLE_CUSTOM);
    CHECK(fs_cycle_bank_sanitize(99u) == FS_CYCLE_CUSTOM);

    CHECK(fs_cycle_bank_limit(0u) == 0u);
    CHECK(fs_cycle_bank_limit(1u) == 15u);
    CHECK(fs_cycle_bank_limit(2u) == 2u);
    CHECK(fs_cycle_bank_limit(4u) == 4u);
    CHECK(fs_cycle_bank_limit(14u) == 14u);
    CHECK(fs_cycle_bank_limit(15u) == 15u);
    CHECK(fs_cycle_bank_limit(16u) == 0u);

    /* Active-switch decisions */
    CHECK(fs_ik129_active_decision(FS_ACTIVE_BYPASS, 0u) == FS_ACTIVE_DEC_TOGGLE_BYPASS);
    CHECK(fs_ik129_active_decision(FS_ACTIVE_BYPASS, 1u) == FS_ACTIVE_DEC_TOGGLE_BYPASS);
    CHECK(fs_ik129_active_decision(FS_ACTIVE_NO_BYPASS, 0u) == FS_ACTIVE_DEC_NONE);
    CHECK(fs_ik129_active_decision(FS_ACTIVE_NO_BYPASS, 1u) == FS_ACTIVE_DEC_UNBYPASS);
    CHECK(fs_ik129_active_decision(FS_ACTIVE_RELOAD, 0u) == FS_ACTIVE_DEC_RELOAD);
    CHECK(fs_ik129_active_decision(FS_ACTIVE_RELOAD, 1u) == FS_ACTIVE_DEC_RELOAD);

    /* Chord / hold capability gates */
    CHECK(fs_ik129_chords_enabled(FS_TRIG_RELEASE, 0u) == 1);
    CHECK(fs_ik129_chords_enabled(FS_TRIG_PRESS_CHORD, 0u) == 1);
    CHECK(fs_ik129_chords_enabled(FS_TRIG_PRESS_INSTANT, 0u) == 0);
    CHECK(fs_ik129_chords_enabled(FS_TRIG_RELEASE, 1u) == 0);       /* Stomp mode: no bank chords */
    CHECK(fs_ik129_chords_enabled(FS_TRIG_PRESS_CHORD, 1u) == 0);
    CHECK(fs_ik129_chords_enabled(FS_TRIG_PRESS_INSTANT, 3u) == 1); /* Looper keeps B+C STOP ALL */

    CHECK(fs_ik129_holds_enabled(FS_TRIG_RELEASE, 0u) == 1);
    CHECK(fs_ik129_holds_enabled(FS_TRIG_PRESS_CHORD, 0u) == 0);
    CHECK(fs_ik129_holds_enabled(FS_TRIG_PRESS_INSTANT, 0u) == 0);
    CHECK(fs_ik129_holds_enabled(FS_TRIG_RELEASE, 1u) == 0);        /* Stomp mode: no 1.2s holds (Freeze safe) */
    CHECK(fs_ik129_holds_enabled(FS_TRIG_PRESS_INSTANT, 3u) == 1);  /* Looper keeps 1s clear */
}

static void test_ik129_press_instant(void) {
    printf("test_ik129_press_instant\n");
    fs_ik129_pend_t p;
    fs_ik129_pend_reset(&p);
    uint8_t cons = 0u;

    /* Release mode never fires via press_step */
    CHECK(fs_ik129_press_step(&p, 1u, 0u, 0u, FS_TRIG_RELEASE, 0u, 0, 0, 0, &cons) == -1);
    CHECK(cons == 0u);

    /* Instant mode fires immediately on tick 0 press edge and marks button consumed */
    CHECK(fs_ik129_press_step(&p, 2u, 0u, 0u, FS_TRIG_PRESS_INSTANT, 0u, 0, 0, 0, &cons) == 1);
    CHECK(cons == 2u);
    /* Staying held does not re-fire */
    CHECK(fs_ik129_press_step(&p, 2u, 2u, 2u, FS_TRIG_PRESS_INSTANT, 0u, 0, 0, 0, &cons) == -1);
    CHECK(cons == 0u);
    /* Release does not fire */
    CHECK(fs_ik129_press_step(&p, 0u, 2u, 2u, FS_TRIG_PRESS_INSTANT, 0u, 0, 0, 0, &cons) == -1);

    /* Simultaneous A+C edge fires lowest bit once and consumes both */
    CHECK(fs_ik129_press_step(&p, 5u, 0u, 0u, FS_TRIG_PRESS_INSTANT, 0u, 0, 0, 0, &cons) == 0);
    CHECK(cons == 5u);

    /* Tuner active: press fires once and consumes so release won't also select a preset */
    CHECK(fs_ik129_press_step(&p, 4u, 0u, 0u, FS_TRIG_PRESS_INSTANT, 0u, 1, 0, 0, &cons) == 2);
    CHECK(cons == 4u);

    /* Looper and Stomp modes leave press_step inert */
    CHECK(fs_ik129_press_step(&p, 1u, 0u, 0u, FS_TRIG_PRESS_INSTANT, 3u, 0, 0, 0, &cons) == -1);
    CHECK(cons == 0u);
    CHECK(fs_ik129_press_step(&p, 1u, 0u, 0u, FS_TRIG_PRESS_INSTANT, 1u, 0, 0, 0, &cons) == -1);
    CHECK(cons == 0u);
    CHECK(fs_ik129_press_step(&p, 1u, 0u, 0u, FS_TRIG_PRESS_CHORD, 1u, 0, 0, 0, &cons) == -1);
    CHECK(cons == 0u);
}

static void test_ik129_press_chord(void) {
    printf("test_ik129_press_chord\n");
    fs_ik129_pend_t p;
    fs_ik129_pend_reset(&p);
    uint8_t cons = 0u;

    /* 1) Single FS A held past 4 ticks (40 ms) fires on tick 4 and marks consumed */
    CHECK(fs_ik129_press_step(&p, 1u, 0u, 0u, FS_TRIG_PRESS_CHORD, 0u, 0, 0, 0, &cons) == -1);
    CHECK(p.btn == 0u && p.ticks == 0u);
    for (uint8_t t = 1u; t < FS_PRESS_CHORD_TICKS; t++) {
        CHECK(fs_ik129_press_step(&p, 1u, 1u, 0u, FS_TRIG_PRESS_CHORD, 0u, 0, 0, 0, &cons) == -1);
        CHECK(cons == 0u);
    }
    CHECK(fs_ik129_press_step(&p, 1u, 1u, 0u, FS_TRIG_PRESS_CHORD, 0u, 0, 0, 0, &cons) == 0);
    CHECK(cons == 1u && p.btn == 0xFFu);
    /* Still holding or releasing does not double-fire */
    CHECK(fs_ik129_press_step(&p, 1u, 1u, 1u, FS_TRIG_PRESS_CHORD, 0u, 0, 0, 0, &cons) == -1);
    CHECK(fs_ik129_press_step(&p, 0u, 1u, 1u, FS_TRIG_PRESS_CHORD, 0u, 0, 0, 0, &cons) == -1);

    /* 2) Second switch joins within 20 ms -> chord cancels pending A, neither fires */
    CHECK(fs_ik129_press_step(&p, 1u, 0u, 0u, FS_TRIG_PRESS_CHORD, 0u, 0, 0, 0, &cons) == -1);
    CHECK(fs_ik129_press_step(&p, 1u, 1u, 0u, FS_TRIG_PRESS_CHORD, 0u, 0, 0, 0, &cons) == -1);
    CHECK(fs_ik129_press_step(&p, 3u, 1u, 3u, FS_TRIG_PRESS_CHORD, 0u, 0, 1, 1, &cons) == -1);
    CHECK(p.btn == 0xFFu);
    /* Releasing B then A while chord_active stays 1 until all released -> never fires */
    CHECK(fs_ik129_press_step(&p, 1u, 3u, 1u, FS_TRIG_PRESS_CHORD, 0u, 0, 1, 0, &cons) == -1);
    CHECK(fs_ik129_press_step(&p, 0u, 1u, 0u, FS_TRIG_PRESS_CHORD, 0u, 0, 0, 0, &cons) == -1);

    /* 3) Ultra-fast tap released after 20 ms (< 40 ms) still fires once and marks consumed */
    CHECK(fs_ik129_press_step(&p, 4u, 0u, 0u, FS_TRIG_PRESS_CHORD, 0u, 0, 0, 0, &cons) == -1);
    CHECK(fs_ik129_press_step(&p, 4u, 4u, 0u, FS_TRIG_PRESS_CHORD, 0u, 0, 0, 0, &cons) == -1);
    CHECK(fs_ik129_press_step(&p, 0u, 4u, 0u, FS_TRIG_PRESS_CHORD, 0u, 0, 0, 0, &cons) == 2);
    CHECK(cons == 4u && p.btn == 0xFFu);

    /* 4) Tuner dismissal in Press-Chord fires immediately (0 ms), not waiting 40 ms */
    CHECK(fs_ik129_press_step(&p, 2u, 0u, 0u, FS_TRIG_PRESS_CHORD, 0u, 1, 0, 0, &cons) == 1);
    CHECK(cons == 2u);

    /* 5) Mid-press mode switch PRESS_CHORD -> PRESS_INSTANT fires pending switch immediately */
    CHECK(fs_ik129_press_step(&p, 1u, 0u, 0u, FS_TRIG_PRESS_CHORD, 0u, 0, 0, 0, &cons) == -1);
    CHECK(p.btn == 0u);
    CHECK(fs_ik129_press_step(&p, 1u, 1u, 0u, FS_TRIG_PRESS_INSTANT, 0u, 0, 0, 0, &cons) == 0);
    CHECK(cons == 1u && p.btn == 0xFFu);
}

/* Integrated ik129 chord + press + tuner tick harness mirroring ik125_panel_ik129.c */
typedef struct {
    fs_ik129_pend_t pend;
    uint8_t prev_mask;
    uint8_t consumed;
    uint8_t chord_active;
    uint8_t chord_cd;
    int tuner_active;
    int bank_steps;
    int fired_count;
    int last_fired;
} ik129_sim_t;

static void ik129_sim_tick(ik129_sim_t *s, uint8_t cur_mask, uint8_t trig_mode) {
    if (s->chord_cd > 0u) s->chord_cd--;
    for (uint8_t k = 0u; k < 3u; k++) {
        uint8_t bit = (uint8_t)(1u << k);
        if ((cur_mask & bit) && !(s->prev_mask & bit)) s->consumed &= (uint8_t)(~bit);
    }
    int fs_a = (cur_mask & 1u) != 0u;
    int fs_b = (cur_mask & 2u) != 0u;
    int fs_c = (cur_mask & 4u) != 0u;
    int chord_ab = fs_a && fs_b && !fs_c && !(s->consumed & 1u) && !(s->consumed & 2u);
    int chord_bc = fs_b && fs_c && !fs_a && !(s->consumed & 2u) && !(s->consumed & 4u);
    int chords_ok = fs_ik129_chords_enabled(trig_mode, 0u);
    int chord_fired = 0;

    if (chords_ok && (chord_ab || chord_bc)) {
        s->consumed |= cur_mask;
        if (!s->chord_active && s->chord_cd == 0u) {
            s->chord_active = 1u;
            s->chord_cd = 20u;
            chord_fired = 1;
            if (s->tuner_active) s->tuner_active = 0;
            else s->bank_steps += chord_ab ? -1 : +1;
        }
    } else if (!chords_ok || cur_mask == 0u) {
        s->chord_active = 0u;
    }

    uint8_t press_consume = 0u;
    int fire = fs_ik129_press_step(&s->pend, cur_mask, s->prev_mask, s->consumed,
                                   trig_mode, 0u, s->tuner_active, s->chord_active,
                                   chord_fired, &press_consume);
    s->consumed |= press_consume;
    if (fire >= 0) {
        if (s->tuner_active) {
            s->tuner_active = 0;
            s->chord_active = 1u;
        } else {
            s->fired_count++;
            s->last_fired = fire;
        }
    }
    for (uint8_t k = 0u; k < 3u; k++) {
        uint8_t bit = (uint8_t)(1u << k);
        if (!(cur_mask & bit) && (s->prev_mask & bit)) s->consumed &= (uint8_t)(~bit);
    }
    s->prev_mask = cur_mask;
}

static void test_ik129_foot_roll_and_tuner_skew(void) {
    printf("test_ik129_foot_roll_and_tuner_skew\n");
    ik129_sim_t s;

    /* 1) Foot roll A (>40ms) -> B while A still held: NO bank chord, B fires cleanly! */
    memset(&s, 0, sizeof s);
    fs_ik129_pend_reset(&s.pend);
    s.last_fired = -1;
    ik129_sim_tick(&s, 1u, FS_TRIG_PRESS_CHORD);
    for (int t = 0; t < 4; t++) ik129_sim_tick(&s, 1u, FS_TRIG_PRESS_CHORD);
    CHECK(s.fired_count == 1 && s.last_fired == 0 && s.bank_steps == 0);
    /* Roll onto B while A is still held */
    ik129_sim_tick(&s, 3u, FS_TRIG_PRESS_CHORD);
    for (int t = 0; t < 4; t++) ik129_sim_tick(&s, 3u, FS_TRIG_PRESS_CHORD);
    CHECK(s.bank_steps == 0 && s.fired_count == 2 && s.last_fired == 1);
    ik129_sim_tick(&s, 0u, FS_TRIG_PRESS_CHORD);
    CHECK(s.bank_steps == 0 && s.fired_count == 2);

    /* 2) Foot roll A (>40ms) -> C while A still held: C is NOT swallowed and fires cleanly! */
    memset(&s, 0, sizeof s);
    fs_ik129_pend_reset(&s.pend);
    s.last_fired = -1;
    ik129_sim_tick(&s, 1u, FS_TRIG_PRESS_CHORD);
    for (int t = 0; t < 4; t++) ik129_sim_tick(&s, 1u, FS_TRIG_PRESS_CHORD);
    CHECK(s.fired_count == 1 && s.last_fired == 0);
    ik129_sim_tick(&s, 5u, FS_TRIG_PRESS_CHORD);
    for (int t = 0; t < 4; t++) ik129_sim_tick(&s, 5u, FS_TRIG_PRESS_CHORD);
    CHECK(s.fired_count == 2 && s.last_fired == 2 && s.bank_steps == 0);

    /* 3) Genuine A+B chord (<40ms) cancels A and steps bank down */
    memset(&s, 0, sizeof s);
    fs_ik129_pend_reset(&s.pend);
    ik129_sim_tick(&s, 1u, FS_TRIG_PRESS_CHORD);
    ik129_sim_tick(&s, 1u, FS_TRIG_PRESS_CHORD);
    ik129_sim_tick(&s, 3u, FS_TRIG_PRESS_CHORD);
    ik129_sim_tick(&s, 0u, FS_TRIG_PRESS_CHORD);
    CHECK(s.bank_steps == -1 && s.fired_count == 0);

    /* 4) Skewed A+B during Tuner dismisses Tuner without stepping bank or firing preset B */
    memset(&s, 0, sizeof s);
    fs_ik129_pend_reset(&s.pend);
    s.tuner_active = 1;
    ik129_sim_tick(&s, 1u, FS_TRIG_PRESS_CHORD);
    CHECK(s.tuner_active == 0 && s.fired_count == 0 && s.bank_steps == 0);
    ik129_sim_tick(&s, 3u, FS_TRIG_PRESS_CHORD);
    for (int t = 0; t < 5; t++) ik129_sim_tick(&s, 3u, FS_TRIG_PRESS_CHORD);
    ik129_sim_tick(&s, 0u, FS_TRIG_PRESS_CHORD);
    CHECK(s.fired_count == 0 && s.bank_steps == 0);
}

static void test_tonex_one_press_trigger(void) {
    printf("test_tonex_one_press_trigger\n");
    /* Release mode (default): does not switch on press, switches on release */
    ui_reset();
    g_st.stomp_mode = 0u; /* A/B Dual */
    g_st.active_slot = 0u;
    g_st.fs_trigger_mode = FS_TRIG_RELEASE;
    g_ctrl.stomp_pressed = 1;
    ui_run(1u);
    CHECK(g_select_count == 0);
    g_ctrl.stomp_pressed = 0;
    ui_run(1u);
    CHECK(g_select_count == 1 && g_last_selected_slot == 1);

    /* Press mode (1 or 2): switches immediately on first tick of press, no double-fire on hold or release */
    ui_reset();
    g_st.stomp_mode = 0u;
    g_st.active_slot = 0u;
    g_st.fs_trigger_mode = FS_TRIG_PRESS_INSTANT;
    g_ctrl.stomp_pressed = 1;
    ui_run(1u);
    CHECK(g_select_count == 1 && g_last_selected_slot == 1);
    /* Hold for 4 seconds: must NOT fire 250ms Tap Tempo, 600ms bypass, or 3s tuner */
    ui_run(400u);
    CHECK(g_select_count == 1 && g_tap_tempo_count == 0 && g_st.bypass == 0u && g_tuner.active == 0u);
    /* Release: must NOT double-fire */
    g_ctrl.stomp_pressed = 0;
    ui_run(2u);
    CHECK(g_select_count == 1 && g_last_selected_slot == 1);

    /* ALT + stomp still cycles stomp_mode in Press mode without switching preset */
    g_ctrl.alt_pressed = 1;
    ui_run(1u);
    g_ctrl.stomp_pressed = 1;
    ui_run(2u);
    CHECK(g_st.stomp_mode == 1u && g_select_count == 1);
    g_ctrl.stomp_pressed = 0;
    g_ctrl.alt_pressed = 0;
    ui_run(2u);
    CHECK(g_select_count == 1);

    /* Tuner dismissal on press edge without switching preset on release */
    g_st.stomp_mode = 0u;
    g_tuner.active = 1u;
    g_ctrl.stomp_pressed = 1;
    ui_run(1u);
    CHECK(g_tuner.active == 0u && g_select_count == 1);
    g_ctrl.stomp_pressed = 0;
    ui_run(2u);
    CHECK(g_select_count == 1);

    /* Looper mode stays intact in Press mode */
    g_st.stomp_mode = 3u;
    g_ctrl.stomp_pressed = 1;
    ui_run(5u);
    CHECK(g_looper_presses == 1 && g_looper_releases == 0);
    g_ctrl.stomp_pressed = 0;
    ui_run(2u);
    CHECK(g_looper_presses == 1 && g_looper_releases == 1);
}

static void test_tonex_one_bank_relative_cycle(void) {
    printf("test_tonex_one_bank_relative_cycle\n");
    ui_reset();
    memset(g_slot_valid, 0, sizeof g_slot_valid);
    /* Populate Bank 01 (slots 0, 2) and Bank 02 (slots 15, 18, 29) and Bank 10 (slots 135, 149) */
    g_slot_valid[0] = 1u;
    g_slot_valid[2] = 1u;
    g_slot_valid[15] = 1u;
    g_slot_valid[18] = 1u;
    g_slot_valid[29] = 1u;
    g_slot_valid[135] = 1u;
    g_slot_valid[149] = 1u;
    /* Bank 03 has only a single valid slot (30) */
    g_slot_valid[30] = 1u;

    g_st.stomp_mode = 2u;
    g_st.ext_cycle_bank = FS_CYCLE_CURRENT_BANK;
    g_st.fs_trigger_mode = FS_TRIG_PRESS_INSTANT;
    g_st.active_slot = 15u; /* Bank 02, slot 1 */

    /* Bank 02: 15 -> 18 -> 29 -> 15 (stays inside Bank 02, skipping empty slots!) */
    g_ctrl.stomp_pressed = 1; ui_run(1u); g_ctrl.stomp_pressed = 0; ui_run(1u);
    CHECK(g_st.active_slot == 18u);
    g_ctrl.stomp_pressed = 1; ui_run(1u); g_ctrl.stomp_pressed = 0; ui_run(1u);
    CHECK(g_st.active_slot == 29u);
    g_ctrl.stomp_pressed = 1; ui_run(1u); g_ctrl.stomp_pressed = 0; ui_run(1u);
    CHECK(g_st.active_slot == 15u);

    /* Bank 10 boundary: 149 -> 135 -> 149 */
    g_st.active_slot = 149u;
    g_ctrl.stomp_pressed = 1; ui_run(1u); g_ctrl.stomp_pressed = 0; ui_run(1u);
    CHECK(g_st.active_slot == 135u);
    g_ctrl.stomp_pressed = 1; ui_run(1u); g_ctrl.stomp_pressed = 0; ui_run(1u);
    CHECK(g_st.active_slot == 149u);

    /* Bank 03 with only 1 valid slot stays put and does not jump to another bank */
    g_st.active_slot = 30u;
    int before = g_select_count;
    g_ctrl.stomp_pressed = 1; ui_run(1u); g_ctrl.stomp_pressed = 0; ui_run(1u);
    CHECK(g_st.active_slot == 30u && g_select_count == before && g_next_valid_count == 0);

    /* 4-LED indicator uses position-in-bank (slot 18 -> pos 3 -> LED 3 in bank colour 0) */
    g_st.active_slot = 18u;
    g_st.ext_step = 0u; /* stale custom-list step must be ignored */
    g_st.ext_led_mode = 1u;
    ui_run(1u);
    CHECK(g_led[0] == -1 && g_led[1] == -1 && g_led[2] == -1 && g_led[3] == 0);

    /* Slot 29 -> pos 14 -> bank 3 (color 3), LED 2 */
    g_st.active_slot = 29u;
    ui_run(1u);
    CHECK(g_led[0] == -1 && g_led[1] == -1 && g_led[2] == 3 && g_led[3] == -1);

    /* First-N bank range: First 4 Slots in Bank 02 (slots 15..18) ignores valid slots 25 & 29 */
    g_slot_valid[17] = 1u;
    g_slot_valid[25] = 1u;
    g_st.ext_cycle_bank = 4u;
    g_st.active_slot = 15u;
    g_ctrl.stomp_pressed = 1; ui_run(1u); g_ctrl.stomp_pressed = 0; ui_run(1u);
    CHECK(g_st.active_slot == 17u);
    g_ctrl.stomp_pressed = 1; ui_run(1u); g_ctrl.stomp_pressed = 0; ui_run(1u);
    CHECK(g_st.active_slot == 18u);
    g_ctrl.stomp_pressed = 1; ui_run(1u); g_ctrl.stomp_pressed = 0; ui_run(1u);
    CHECK(g_st.active_slot == 15u);

    /* Active slot outside First 4 (slot 27, pos=12, even when only slot 15 is valid in 0..3) enters at first valid slot 15 */
    g_slot_valid[17] = 0u;
    g_slot_valid[18] = 0u;
    g_slot_valid[27] = 1u;
    g_st.active_slot = 27u;
    g_ctrl.stomp_pressed = 1; ui_run(1u); g_ctrl.stomp_pressed = 0; ui_run(1u);
    CHECK(g_st.active_slot == 15u);

    /* Active slot outside First 3 when first 3 slots of bank are all empty stays put (never jumps banks) */
    g_slot_valid[50] = 1u;
    g_st.ext_cycle_bank = 3u;
    g_st.active_slot = 50u;
    before = g_select_count;
    g_ctrl.stomp_pressed = 1; ui_run(1u); g_ctrl.stomp_pressed = 0; ui_run(1u);
    CHECK(g_st.active_slot == 50u && g_select_count == before && g_next_valid_count == 0);

    /* Out-of-range bank slot falls back to normal preset LED on ALT instead of reading unused bank colors */
    g_st.ext_cycle_bank = 4u;
    g_st.ext_led_mode = 1u;
    g_st.color_idx = 5u;
    g_st.out_peak = 0.0f;
    g_st.active_slot = 19u; /* Bank 02, pos 4 >= limit 4 */
    CHECK(fs_tonex_one_ext_led_step(g_st.ext_cycle_bank, g_st.ext_step, g_st.active_slot) == -1);
    ui_run(1u);
    CHECK(g_led[LED_BASS] == -1 && g_led[LED_MID] == -1 && g_led[LED_TREB] == -1 && g_led[LED_ALT] == 5);

    /* Non-multiple-of-15 total_slots clamps cleanly without reading past total_slots */
    g_slot_valid[15] = 1u;
    g_slot_valid[16] = 1u;
    CHECK(fs_tonex_one_bank_next(15u, 17u, FS_CYCLE_CURRENT_BANK, dsp_slot_is_valid) == 16);
    CHECK(fs_tonex_one_bank_next(16u, 17u, FS_CYCLE_CURRENT_BANK, dsp_slot_is_valid) == 15);
}

int main(void) {
    test_sanitizers_and_decisions();
    test_ik129_press_instant();
    test_ik129_press_chord();
    test_ik129_foot_roll_and_tuner_skew();
    test_tonex_one_press_trigger();
    test_tonex_one_bank_relative_cycle();
    if (g_failed) {
        fprintf(stderr, "FAILED\n");
        return 1;
    }
    printf("ALL PASSED\n");
    return 0;
}
