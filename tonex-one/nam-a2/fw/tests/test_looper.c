/* Host unit tests for the looper state machine (fw/looper.c), built with the host gcc:
 *   sh fw/tests/run_host_tests.sh
 * The firmware file is included directly so its static state can be checked; the board, SDRAM
 * and USB calls it makes are stubbed below. */
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <math.h>

#include "../looper.c"

/* ---- stubs ---------------------------------------------------------------------------- */
static unsigned char g_sdram[4u << 20];
static size_t g_sdram_used;
int sdram_ok(void) { return 1; }
size_t sdram_bytes_free(void) { return sizeof g_sdram - g_sdram_used; }
void *sdram_alloc(size_t n) { void *p = g_sdram + g_sdram_used; g_sdram_used += n; return p; }
static uint8_t g_last_syx[64];
static int g_last_syx_n;
void usb_midi_send_sysex(const uint8_t *d, int n) { if (n <= 64) { memcpy(g_last_syx, d, (size_t)n); g_last_syx_n = n; } }
void board_led_color_idx(int led, uint8_t c) { (void)led; (void)c; }

/* ---- helpers -------------------------------------------------------------------------- */
static int g_failed;
#define CHECK(cond) do { if (!(cond)) { printf("  FAIL %s:%d  %s\n", __FILE__, __LINE__, #cond); g_failed = 1; } } while (0)

static uint32_t g_tick = 1000u;
static void tap_stomp(void) { looper_stomp_press(g_tick); looper_stomp_release(5u); g_tick += 200u; }
static void run_frames(uint32_t n) {
    for (uint32_t k = 0; k < n; k++) { float l = 0.25f, r = -0.25f; looper_sample(&l, &r); }
}
static int recording_count(void) {
    int n = 0;
    for (int i = 0; i < LOOP_N; i++) n += g_loop[i].state == LOOP_REC;
    return n;
}
static void reset(void) { g_sdram_used = 0; memset(g_sdram, 0, sizeof g_sdram); looper_init(); g_tick = 1000u; }

/* ---- tests ---------------------------------------------------------------------------- */

/* User report 2026-12-07: recording loop 1, ALT to loop 2, stomp again = two loops recording
 * and no way out. Leaving a recording loop must close it first. */
static void alt_out_of_recording_first_loop_closes_it(void) {
    reset();
    CHECK(looper_ready());
    tap_stomp();                              /* loop 1: record */
    CHECK(g_loop[0].state == LOOP_REC);
    run_frames(48000u);
    looper_select_next();                     /* ALT */
    CHECK(g_sel == 1u);
    CHECK(g_loop[0].state == LOOP_PLAY);      /* closed and playing, like a stomp press */
    CHECK(g_loop[0].length == 48000u);
    CHECK(recording_count() == 0);
    tap_stomp();                              /* loop 2: record */
    CHECK(g_loop[1].state == LOOP_REC);
    CHECK(recording_count() == 1);
}

static void alt_out_of_later_loop_closes_on_the_cycle_grid(void) {
    reset();
    tap_stomp(); run_frames(48000u); tap_stomp();      /* loop 1 = 1 s cycle, playing */
    CHECK(g_loop[0].state == LOOP_PLAY);
    looper_select_next();
    tap_stomp();                                        /* loop 2 recording */
    run_frames(60000u);                                 /* 1.25 cycles: rounds to 1 cycle */
    looper_select_next();
    CHECK(g_sel == 2u);
    CHECK(g_loop[1].state == LOOP_PLAY);
    CHECK(g_loop[1].length == 48000u);
    CHECK(recording_count() == 0);

    looper_select_next();                               /* back to loop 1, nothing recording */
    looper_select_next();
    tap_stomp();                                        /* loop 2 is playing: tap mutes it */
    CHECK(g_loop[1].state == LOOP_MUTE || g_loop[1].state == LOOP_PLAY);
}

static void alt_out_before_cycle_end_finishes_by_itself(void) {
    reset();
    tap_stomp(); run_frames(48000u); tap_stomp();
    looper_select_next();
    tap_stomp();
    run_frames(80000u);                                 /* 1.67 cycles: rounds up to 2 */
    looper_select_next();
    CHECK(g_loop[1].state == LOOP_REC && g_loop[1].close_at == 96000u);
    run_frames(16000u);                                 /* reaches the cycle boundary */
    CHECK(g_loop[1].state == LOOP_PLAY);
    CHECK(g_loop[1].length == 96000u);
    CHECK(recording_count() == 0);
}

static void app_select_while_recording_closes_too(void) {
    reset();
    tap_stomp(); run_frames(24000u);
    looper_cmd(1u, 2u, 0u, g_tick);                             /* app picks loop 3 */
    CHECK(g_sel == 2u);
    CHECK(g_loop[0].state == LOOP_PLAY);
    CHECK(recording_count() == 0);
    looper_cmd(1u, 2u, 0u, g_tick);                             /* same loop again: no-op */
    CHECK(g_sel == 2u);
}

static void alt_on_idle_loops_only_moves(void) {
    reset();
    looper_select_next(); looper_select_next(); looper_select_next();
    CHECK(g_sel == SEL_ALL);                    /* the fourth stop: all loops */
    looper_select_next();
    CHECK(g_sel == 0u);
    for (int i = 0; i < LOOP_N; i++) CHECK(g_loop[i].state == LOOP_EMPTY);
}

/* A knob turned slowly from `from` to `to` (100 Hz readings, ~0.01 apart). band < 0 = Volume. */
static void turn(int band, float from, float to) {
    int n = (int)ceilf(fabsf(to - from) / 0.01f);
    for (int k = 0; k <= n; k++) {
        float p = n ? from + (to - from) * (float)k / (float)n : from;
        if (band < 0) looper_sel_knob(p); else looper_tone_knob(band, p);
    }
}
static int near(float a, float b) { return fabsf(a - b) < 0.005f; }

/* A tone knob that hasn't met the stored setting scales it toward the end being turned to, so
 * knob and setting reach that end together; once met, the knob sets it directly. */
static void knobs_set_the_selected_loops_tone_without_jumps(void) {
    reset();
    for (int i = 0; i < LOOP_N; i++)
        for (int b = 0; b < LEQ_BANDS; b++) CHECK(g_loop[i].tone_cc[b] == 64u && g_loop[i].eq.flat);
    const float flat = 64.0f / 127.0f;
    turn(0, 0.10f, 0.30f);                      /* below the stored flat: Bass rises, scaled */
    CHECK(near(g_loop[0].tone[0], 1.0f - (1.0f - flat) * 0.70f / 0.90f) && !g_loop[0].eq.flat);
    turn(0, 0.30f, 1.00f);                      /* both reach the top together */
    CHECK(g_loop[0].tone_cc[0] == 127u);
    turn(0, 1.00f, 0.60f);                      /* met: the knob sets it directly */
    CHECK(g_loop[0].tone_cc[0] == 76u);
    CHECK(g_loop[0].level_cc == 127u);          /* tone, never the level */
    CHECK(g_loop[1].tone_cc[0] == 64u && g_loop[0].tone_cc[1] == 64u); /* nothing else moved */

    looper_select_next();                       /* loop 2: Bass scales its own 64 */
    turn(0, 0.60f, 0.30f);
    CHECK(near(g_loop[1].tone[0], flat * 0.30f / 0.60f));
    CHECK(g_loop[0].tone_cc[0] == 76u);         /* loop 1 keeps its own */

    looper_cmd(12u, 1u, 100u, g_tick);          /* the app sets loop 2's Mid: the knob scales from it */
    CHECK(g_loop[1].tone_cc[1] == 100u);
    turn(1, 0.20f, 0.50f);
    CHECK(near(g_loop[1].tone[1], 1.0f - (1.0f - 100.0f / 127.0f) * 0.50f / 0.80f));

    turn(2, 0.20f, 0.20f);                      /* Treble learns 0.20 ... */
    looper_tone_knob(2, 0.80f);                 /* ... a jump (turned in another mode): learn only */
    CHECK(g_loop[1].tone_cc[2] == 64u);
    looper_tone_knob(2, 0.79f);                 /* then a small turn down lowers it a little */
    CHECK(g_loop[1].tone[2] < flat && g_loop[1].tone_cc[2] >= 63u);

    looper_cmd(11u, 1u, 64u, g_tick); looper_cmd(12u, 1u, 64u, g_tick); looper_cmd(13u, 1u, 64u, g_tick);
    CHECK(g_loop[1].eq.flat);                   /* every band back at 64: filters bypassed */
    looper_tone_knob(3, 0.5f);                  /* no such band: ignored */
}

/* User report 2026-12-07 (v1.3.41): "eq works but volume knob doesnt". A loop starts at 100 %, so
 * a knob that had to pass the stored level never caught it short of fully clockwise. Volume now
 * turns the level down at once from wherever it sits. */
static void volume_turns_a_full_loop_down_from_any_position(void) {
    reset();
    CHECK(g_loop[0].level_cc == 127u);
    looper_sel_knob(0.50f);                     /* first reading: learn only */
    looper_sel_knob(0.49f);
    CHECK(g_loop[0].level_cc < 127u);           /* the first nudge down already lowers it */
    turn(-1, 0.49f, 0.25f);
    CHECK(near(g_loop[0].level, 0.50f));        /* half the knob's travel to 0 = half the level */
    turn(-1, 0.25f, 0.00f);
    CHECK(g_loop[0].level_cc == 0u);            /* both reach 0 together ... */
    turn(-1, 0.00f, 0.30f);
    CHECK(near(g_loop[0].level, 0.30f));        /* ... and from there the knob sets it directly */
}

/* In Looper mode Volume sets the selected loop's level, and each loop scales from its own. */
static void volume_sets_the_selected_loop(void) {
    reset();
    turn(-1, 0.30f, 0.30f);
    turn(-1, 0.30f, 0.00f); turn(-1, 0.00f, 0.30f); /* loop 1 at 30 % */
    looper_select_next();                       /* loop 2 (100 %): turning up can't raise it */
    turn(-1, 0.30f, 0.60f);
    CHECK(g_loop[1].level_cc == 127u && near(g_loop[0].level, 0.30f));
    turn(-1, 0.60f, 0.30f);                     /* down: scaled from its own 100 % */
    CHECK(near(g_loop[1].level, 0.50f));
    CHECK(near(g_loop[0].level, 0.30f));

    turn(1, 0.00f, 1.00f);                      /* Mid: loop 2's tone, not its level */
    CHECK(near(g_loop[1].level, 0.50f) && g_loop[1].tone_cc[1] == 127u);

    looper_cmd(5u, 1u, 100u, g_tick);           /* the app sets it: Volume scales from 100 */
    CHECK(g_loop[1].level_cc == 100u);
    turn(-1, 0.30f, 0.65f);
    CHECK(near(g_loop[1].level, 1.0f - (1.0f - 100.0f / 127.0f) * 0.35f / 0.70f));
}

/* A key / MIDI button per loop acts like the stomp on that loop. */
static void tap_loop_is_the_stomp_on_that_loop(void) {
    reset();
    looper_cmd(9u, 1u, 0u, g_tick); g_tick += 200u;     /* loop 2: select + record */
    CHECK(g_sel == 1u && g_loop[1].state == LOOP_REC);
    run_frames(48000u);
    looper_cmd(9u, 1u, 0u, g_tick); g_tick += 200u;     /* loop 2 again: play */
    CHECK(g_loop[1].state == LOOP_PLAY && g_loop[1].length == 48000u);
    looper_cmd(9u, 1u, 0u, g_tick); g_tick += 200u;     /* mute */
    CHECK(g_loop[1].state == LOOP_MUTE);
    looper_cmd(9u, 1u, 0u, g_tick); g_tick += 200u;     /* a tap unmutes at once (no hold) */
    CHECK(g_loop[1].state == LOOP_PLAY);

    looper_cmd(9u, 0u, 0u, g_tick); g_tick += 200u;     /* loop 1: record while 2 plays */
    CHECK(g_sel == 0u && g_loop[0].state == LOOP_REC && g_loop[1].state == LOOP_PLAY);
    run_frames(30000u);
    looper_cmd(9u, 2u, 0u, g_tick); g_tick += 200u;     /* loop 3: closes loop 1, records 3 */
    CHECK(g_loop[0].state != LOOP_REC || g_loop[0].close_at != 0u);
    CHECK(g_loop[2].state == LOOP_REC);
    run_frames(48000u);
    CHECK(recording_count() == 1);
    looper_cmd(9u, 7u, 0u, g_tick);                     /* out of range: ignored */
    CHECK(g_sel == 2u);
}

static void quick_taps_on_different_loops_do_not_stop_all(void) {
    reset();
    tap_stomp(); run_frames(48000u); tap_stomp();       /* loop 1 playing */
    looper_select_next(); tap_stomp(); run_frames(48000u); tap_stomp(); /* loop 2 playing */
    looper_cmd(9u, 0u, 0u, g_tick);                      /* mute loop 1 */
    looper_cmd(9u, 1u, 0u, g_tick + 10u);                /* 100 ms later: mute loop 2 */
    CHECK(g_restart == 0u);
    CHECK(g_loop[0].state == LOOP_MUTE && g_loop[1].state == LOOP_MUTE);
    looper_cmd(9u, 1u, 0u, g_tick + 20u);                /* loop 2 twice quickly: stop all */
    CHECK(g_restart == 1u);
    looper_cmd(9u, 0u, 0u, g_tick + 200u);               /* any tap restarts them */
    CHECK(g_restart == 0u);
}

static void clear_one_loop_leaves_the_others(void) {
    reset();
    tap_stomp(); run_frames(48000u); tap_stomp();       /* loop 1 */
    looper_select_next(); tap_stomp(); run_frames(48000u); tap_stomp(); /* loop 2 */
    CHECK(g_sel == 1u);
    looper_cmd(10u, 0u, 0u, g_tick);                     /* clear loop 1 (not selected) */
    CHECK(g_loop[0].state == LOOP_EMPTY && g_loop[0].length == 0u);
    CHECK(g_loop[1].state == LOOP_PLAY && g_loop[1].length == 48000u);
    CHECK(g_sel == 1u);
    CHECK(g_cycle == 48000u);                            /* loop 2 still sets the cycle */
    looper_cmd(10u, 1u, 0u, g_tick);
    CHECK(g_used == 0u && g_cycle == 0u);                /* all empty: memory back */
    CHECK(looper_loop_on(0) == 0 && looper_loop_on(1) == 0);
}

static void loop_lights_follow_recording_and_playing(void) {
    reset();
    CHECK(!looper_loop_on(0));
    looper_cmd(9u, 0u, 0u, g_tick); g_tick += 200u;
    CHECK(looper_loop_on(0));                            /* recording */
    run_frames(48000u);
    looper_cmd(9u, 0u, 0u, g_tick); g_tick += 200u;
    CHECK(looper_loop_on(0));                            /* playing */
    looper_cmd(7u, 0u, 0u, g_tick);
    CHECK(!looper_loop_on(0));                           /* stopped */
    CHECK(!looper_loop_on(5));
}

/* User request 2026-12-07: ALT after loop 3 selects all loops. One stomp stops them all (the
 * next starts them again), a hold of 1..3 s clears them all, Volume turns them all together. */
static void two_loops(void) {
    tap_stomp(); run_frames(48000u); tap_stomp();                       /* loop 1 playing */
    looper_select_next(); tap_stomp(); run_frames(48000u); tap_stomp(); /* loop 2 playing */
}
static void select_all(void) { while (g_sel != SEL_ALL) looper_select_next(); }

static void all_loops_one_stomp_stops_and_starts_them(void) {
    reset();
    two_loops();
    looper_select_next();                       /* loop 3 */
    looper_select_next();                       /* all */
    CHECK(g_sel == SEL_ALL);
    tap_stomp();
    CHECK(g_restart == 1u && !any_playing());
    CHECK(g_loop[2].state == LOOP_EMPTY);       /* an empty loop is not recorded */
    run_frames(1000u);
    tap_stomp();                                /* start them again, together from the top */
    CHECK(g_restart == 0u);
    CHECK(g_loop[0].state == LOOP_PLAY && g_loop[1].state == LOOP_PLAY);
    CHECK(g_loop[0].pos == 0u && g_loop[1].pos == 0u);

    looper_cmd(1u, 0u, 0u, g_tick); tap_stomp();   /* mute loop 1 by itself */
    CHECK(g_loop[0].state == LOOP_MUTE);
    select_all(); tap_stomp();                      /* loop 2 still plays: stop all */
    CHECK(!any_playing());
    tap_stomp();                                    /* restart: loop 1 stays muted as it was */
    CHECK(g_loop[0].state == LOOP_MUTE && g_loop[1].state == LOOP_PLAY);
    tap_stomp(); tap_stomp();                       /* stop, start */
    looper_cmd(7u, 1u, 0u, g_tick);                 /* everything muted, no restart pending */
    CHECK(!any_playing() && g_restart == 0u);
    tap_stomp();                                    /* starts every loop with audio */
    CHECK(g_loop[0].state == LOOP_PLAY && g_loop[1].state == LOOP_PLAY);
}

static void all_loops_hold_clears_them_all(void) {
    reset();
    two_loops();
    select_all();
    looper_stomp_press(g_tick);                 /* hold: stops them on the press... */
    CHECK(!any_playing());
    looper_stomp_hold(120u);
    CHECK(looper_clear_armed());
    looper_stomp_release(150u);                 /* ...and clears them all at 1.5 s */
    for (int i = 0; i < LOOP_N; i++) CHECK(g_loop[i].state == LOOP_EMPTY);
    CHECK(g_used == 0u && g_cycle == 0u);

    /* a hold while they are stopped never starts them first */
    two_loops(); select_all(); tap_stomp();     /* stopped, restart pending */
    looper_stomp_press(g_tick += 200u);
    looper_stomp_hold(120u);
    CHECK(!any_playing());
    looper_stomp_release(150u);
    CHECK(!any_audio());

    /* nothing recorded: a hold arms nothing */
    select_all();
    looper_stomp_press(g_tick += 200u);
    looper_stomp_hold(120u);
    CHECK(!looper_clear_armed());
    looper_stomp_release(150u);
}

static void all_loops_volume_keeps_their_balance(void) {
    reset();
    two_loops();
    looper_cmd(5u, 0u, 100u, g_tick);
    looper_cmd(5u, 1u, 50u, g_tick);
    select_all();
    looper_sel_knob(0.50f);                     /* learn */
    looper_sel_knob(0.45f); looper_sel_knob(0.40f); looper_sel_knob(0.35f); /* -0.15 */
    CHECK(g_loop[0].level_cc == 81u);           /* 100 - 19 */
    CHECK(g_loop[1].level_cc == 31u);           /*  50 - 19 */
    CHECK(g_loop[2].level_cc == 127u);          /* empty loop untouched */
    looper_sel_knob(0.95f);                     /* a jump (knob turned in another mode): learn */
    CHECK(g_loop[0].level_cc == 81u);
    looper_sel_knob(1.00f);
    CHECK(g_loop[0].level_cc == 87u && g_loop[1].level_cc == 37u);
    looper_cmd(5u, 3u, 64u, g_tick);            /* the app: every loop to one level */
    for (int i = 0; i < LOOP_N; i++) CHECK(g_loop[i].level_cc == 64u);
}

static void all_loops_from_a_mapped_button(void) {
    reset();
    two_loops();
    looper_cmd(9u, 3u, 0u, g_tick); g_tick += 200u;   /* tap "all loops": stop */
    CHECK(g_sel == SEL_ALL && !any_playing());
    CHECK(looper_loop_on(3) == 0);
    looper_cmd(9u, 3u, 0u, g_tick); g_tick += 200u;   /* start */
    CHECK(looper_loop_on(3) == 1);
    looper_cmd(9u, 0u, 0u, g_tick); g_tick += 200u;   /* loop 1's own button: back to loop 1, mute */
    CHECK(g_sel == 0u && g_loop[0].state == LOOP_MUTE);
    looper_cmd(10u, 3u, 0u, g_tick);                  /* clear all */
    CHECK(!any_audio());
}

static void all_loops_tone_knobs_move_them_together(void) {
    reset();
    two_loops();
    looper_cmd(11u, 0u, 100u, g_tick);
    select_all();
    looper_tone_knob(0, 0.50f);                 /* learn */
    looper_tone_knob(0, 0.45f); looper_tone_knob(0, 0.40f); looper_tone_knob(0, 0.35f); /* -0.15 */
    CHECK(g_loop[0].tone_cc[0] == 81u);         /* 100 - 19 */
    CHECK(g_loop[1].tone_cc[0] == 45u);         /*  64 - 19 */
    CHECK(g_loop[2].tone_cc[0] == 64u);         /* empty loop untouched */
    for (int k = 0; k < 40; k++) looper_tone_knob(0, 0.35f + 0.005f * (float)(k + 1)); /* slow turn */
    CHECK(g_loop[0].tone_cc[0] == 106u);        /* small steps add up, nothing rounds away */
    looper_tone_knob(0, 0.95f);                 /* a jump: learn only */
    CHECK(g_loop[0].tone_cc[0] == 106u);
    looper_cmd(13u, 3u, 30u, g_tick);           /* the app: every loop's Treble */
    for (int i = 0; i < LOOP_N; i++) CHECK(g_loop[i].tone_cc[2] == 30u);
    looper_cmd(13u, 9u, 70u, g_tick);           /* > 3: the selected loop (all) */
    for (int i = 0; i < LOOP_N; i++) CHECK(g_loop[i].tone_cc[2] == 70u);
}

/* Gain in dB of the three bands set to `cc`, for a sine at f Hz. */
static float eq_gain_db(uint8_t bass, uint8_t mid, uint8_t treb, float f) {
    leq_t q; leq_state_t z; memset(&z, 0, sizeof z);
    uint8_t cc[LEQ_BANDS] = { bass, mid, treb };
    leq_design(&q, cc);
    double in2 = 0.0, out2 = 0.0;
    for (int n = 0; n < 96000; n++) {
        float x = sinf(6.2831853f * f * (float)n / 48000.0f), l = x, r = x;
        if (!q.flat) leq_run(&q, &z, &l, &r);
        if (n >= 48000) { in2 += (double)x * x; out2 += (double)l * l; }
    }
    return (float)(10.0 * log10(out2 / in2));
}

static void loop_eq_bands_shape_the_right_frequencies(void) {
    CHECK(fabsf(leq_exp2(0.99657843f) - 1.99526231f) < 1e-5f);     /* 10^(12/40) */
    CHECK(fabsf(leq_cc_db(127) - 12.0f) < 1e-6f && fabsf(leq_cc_db(0) + 12.0f) < 1e-6f && leq_cc_db(64) == 0.0f);
    float g;
    g = eq_gain_db(127, 64, 64, 50.0f);   CHECK(g > 9.0f && g < 12.3f);   /* Bass +12 */
    g = eq_gain_db(127, 64, 64, 5000.0f); CHECK(fabsf(g) < 0.5f);
    g = eq_gain_db(0, 64, 64, 50.0f);     CHECK(g < -9.0f && g > -12.3f); /* Bass -12 */
    g = eq_gain_db(64, 127, 64, 800.0f);  CHECK(fabsf(g - 12.0f) < 0.3f); /* Mid +12 */
    g = eq_gain_db(64, 127, 64, 50.0f);   CHECK(fabsf(g) < 1.0f);
    g = eq_gain_db(64, 0, 64, 800.0f);    CHECK(fabsf(g + 12.0f) < 0.3f);
    g = eq_gain_db(64, 64, 127, 12000.0f); CHECK(g > 10.0f && g < 12.3f); /* Treble +12 */
    g = eq_gain_db(64, 64, 127, 100.0f);  CHECK(fabsf(g) < 0.5f);
    g = eq_gain_db(64, 64, 0, 12000.0f);  CHECK(g < -10.0f && g > -12.3f);
    g = eq_gain_db(64, 64, 64, 1000.0f);  CHECK(g == 0.0f);               /* flat = untouched */
}

/* The loop's tone colours its playback only; the recording stays as played. */
static void loop_tone_changes_playback_not_the_recording(void) {
    reset();
    tap_stomp(); run_frames(48000u); tap_stomp();       /* loop 1 playing (constant +0.25 / -0.25) */
    run_frames(48000u);
    int16_t before = g_pool[(g_loop[0].start + 24000u) * 2u];
    float l = 0.0f, r = 0.0f;
    run_frames(1000u - g_loop[0].pos % 1000u);
    looper_sample(&l, &r);
    float flat_out = l;
    looper_cmd(11u, 0u, 0u, g_tick);                    /* Bass -12 dB: a DC signal drops ~12 dB */
    run_frames(48000u);
    l = r = 0.0f; looper_sample(&l, &r);
    CHECK(fabsf(flat_out - 0.25f) < 0.01f);
    CHECK(fabsf(l) < 0.25f * 0.3f && fabsf(l) > 0.0f);
    CHECK(g_pool[(g_loop[0].start + 24000u) * 2u] == before);
}

static void state_report_carries_each_loops_tone(void) {
    reset();
    looper_cmd(11u, 0u, 10u, g_tick);
    looper_cmd(12u, 1u, 20u, g_tick);
    looper_cmd(13u, 2u, 127u, g_tick);
    looper_cmd(6u, 0u, 0u, g_tick);
    CHECK(g_last_syx_n == 36);
    CHECK(g_last_syx[4] == 0x5Cu && g_last_syx[35] == 0xF7u);
    const uint8_t *t = g_last_syx + 23;                 /* after sel, mem, restart, 3x4, 3 in levels */
    CHECK(t[0] == 10u && t[1] == 64u && t[2] == 64u);
    CHECK(t[3] == 64u && t[4] == 20u && t[5] == 64u);
    CHECK(t[6] == 64u && t[7] == 64u && t[8] == 127u);
}

/* ---- reverse / half speed (v1.3.46) ------------------------------------------------------ */

/* Loop 1 holds one second of silence with +0.5 at frame 1000 and -0.5 at frame 2000, and has
 * played once (its seam is baked). */
static void marked_loop(void) {
    reset();
    tap_stomp();
    for (uint32_t k = 0; k < 48000u; k++) {
        float v = (k == 1000u) ? 0.5f : (k == 2000u ? -0.5f : 0.0f);
        float l = v, r = v;
        looper_sample(&l, &r);
    }
    tap_stomp();
    run_frames(48000u);
}

/* Runs n frames with no input and returns the frames (from now) of the first +peak and -peak. */
static void find_marks(uint32_t n, long *pos_at, long *neg_at) {
    *pos_at = *neg_at = -1;
    for (uint32_t k = 0; k < n; k++) {
        float l = 0.0f, r = 0.0f;
        looper_sample(&l, &r);
        if (l > 0.4f && *pos_at < 0) *pos_at = (long)k;
        if (l < -0.4f && *neg_at < 0) *neg_at = (long)k;
    }
}

static void reverse_plays_the_loop_backwards(void) {
    marked_loop();
    long p, q;
    find_marks(48000u, &p, &q);
    CHECK(p >= 0 && q - p == 1000);                     /* forward: + then - 1000 frames later */
    looper_cmd(14u, 0u, 1u, g_tick);
    CHECK(g_loop[0].rev == 1u && looper_mode_on(0, 0) == 1);
    find_marks(48000u, &p, &q);
    CHECK(p >= 0 && q >= 0 && p - q == 1000);           /* reversed: - first, + 1000 frames later */
    long p2, q2;
    find_marks(48000u, &p2, &q2);
    CHECK(p2 == p && q2 == q);                          /* still one second around */
    looper_cmd(14u, 0u, 2u, g_tick);                    /* flip back */
    CHECK(g_loop[0].rev == 0u);
}

static void half_speed_takes_twice_as_long_an_octave_down(void) {
    marked_loop();
    looper_cmd(15u, 0u, 1u, g_tick);
    long p, q;
    find_marks(96000u, &p, &q);
    CHECK(p >= 0 && q - p == 2000);                     /* the marks twice as far apart */
    long p2, q2;
    find_marks(96000u, &p2, &q2);
    CHECK(p2 == p && q2 == q);                          /* a lap takes two seconds */
    looper_cmd(14u, 0u, 1u, g_tick);                    /* reverse and half together */
    find_marks(96000u, &p, &q);
    CHECK(p >= 0 && q >= 0 && p - q == 2000);
}

static void reverse_waits_for_the_seam_and_restarts_from_the_end(void) {
    reset();
    tap_stomp(); run_frames(1000u);
    looper_cmd(14u, 0u, 1u, g_tick);                    /* set while recording */
    run_frames(47000u); tap_stomp();
    CHECK(g_loop[0].tail_xfd_len > 0u);
    uint32_t before = g_loop[0].pos;
    run_frames(10u);
    CHECK(g_loop[0].pos == before + 10u);               /* forward while the seam is baked */
    run_frames(1000u);
    uint32_t a = g_loop[0].pos;
    run_frames(10u);
    CHECK(g_loop[0].pos == a - 10u);                    /* then backwards */
    looper_cmd(4u, 0u, 0u, g_tick);                     /* stop all */
    tap_stomp();                                        /* starts them again */
    CHECK(g_loop[0].pos == g_loop[0].length - 1u);      /* from the top as heard: the end */
}

static void all_loops_flip_together(void) {
    reset();
    two_loops();
    looper_cmd(14u, 1u, 1u, g_tick);                    /* loop 2 reversed */
    CHECK(looper_mode_on(SEL_ALL, 0) == 1);
    looper_cmd(14u, SEL_ALL, 2u, g_tick);               /* some have it: flip = all on */
    CHECK(g_loop[0].rev && g_loop[1].rev && looper_mode_on(SEL_ALL, 0) == 2);
    looper_cmd(14u, SEL_ALL, 2u, g_tick);               /* all have it: flip = all off */
    CHECK(!g_loop[0].rev && !g_loop[1].rev && looper_mode_on(SEL_ALL, 0) == 0);
}

static void alt_held_knobs_set_direction_and_speed(void) {
    marked_loop();
    float tone0 = g_loop[0].tone[0];
    looper_alt_begin(0.5f, 0.5f);
    CHECK(looper_alt_turn(0, 0.45f) == 0 && !g_loop[0].rev);  /* a nudge does nothing */
    CHECK(looper_alt_turn(0, 0.40f) == 1 && g_loop[0].rev);   /* Bass turned back: reverse */
    CHECK(looper_alt_turn(0, 0.47f) == 0 && g_loop[0].rev);
    CHECK(looper_alt_turn(0, 0.49f) == 1 && !g_loop[0].rev);  /* turned up again: forward */
    CHECK(looper_alt_turn(1, 0.30f) == 1 && g_loop[0].half);  /* Mid turned back: half speed */
    CHECK(g_loop[0].tone[0] == tone0);                        /* the tone stayed */
    CHECK(g_pick[0].last == 0.49f && g_pick[0].caught == 0u);  /* and only learned the knob */
    looper_tone_knob(0, 0.50f);                               /* a turn after ALT: no jump */
    CHECK(fabsf(g_loop[0].tone[0] - tone0) < 0.02f);
}

static void state_report_carries_each_loops_modes(void) {
    reset();
    looper_cmd(14u, 0u, 1u, g_tick);
    looper_cmd(15u, 1u, 1u, g_tick);
    looper_cmd(14u, 2u, 1u, g_tick);
    looper_cmd(15u, 2u, 1u, g_tick);
    looper_cmd(6u, 0u, 0u, g_tick);
    CHECK(g_last_syx_n == 36);
    CHECK(g_last_syx[32] == 1u && g_last_syx[33] == 2u && g_last_syx[34] == 3u);
}

/* ---- sync between loops (#151) ---------------------------------------------------------- */

/* 1 if loop i reads, on the next frame, the frame that is in time with the cycle (see the rule
 * above loop_align in looper.c). */
static int in_time(int i) {
    const loop_t *L = &g_loop[i];
    long long c = g_cycle, ph = (g_cph + 1u) % g_cycle, p = L->pos, s = L->sub, t = L->top, x;
    if (!L->half) x = L->rev ? p - t + 1 + ph : p - t - ph;
    else          x = L->rev ? 2 * p - s - 2 * t + 2 + ph : 2 * p + s - 2 * t - ph;
    return ((x % c) + c) % c == 0;
}

/* Runs n frames; input 0.2 on frame `at` (or none). */
static void run_with_mark(uint32_t n, uint32_t at) {
    for (uint32_t k = 0; k < n; k++) {
        float v = (k == at) ? 0.2f : 0.0f, l = v, r = v;
        looper_sample(&l, &r);
    }
}

/* Over one cycle of silence, counts the frames where loop 1's mark (0.3) and loop 2's (0.2) are
 * heard together (0.5) and apart. In time = together once, never apart. */
static void count_marks(int *together, int *apart) {
    *together = *apart = 0;
    for (uint32_t k = 0; k < 48000u; k++) {
        float l = 0.0f, r = 0.0f;
        looper_sample(&l, &r);
        if (l > 0.45f) (*together)++;
        else if (l > 0.12f) (*apart)++;
    }
}

/* Loop 1 (1 s) has a mark at frame 1000. Loop 2 starts recording 10000 frames into the cycle,
 * its player hits a mark on loop 1's mark, and the closing press comes `late` frames after the
 * cycle (trimmed back to one cycle). */
static void layered_loops(uint32_t late) {
    reset();
    tap_stomp();
    for (uint32_t k = 0; k < 48000u; k++) {
        float v = (k == 1000u) ? 0.3f : 0.0f, l = v, r = v;
        looper_sample(&l, &r);
    }
    tap_stomp();                                 /* loop 1 closes: cycle = 1 s */
    run_frames(0);
    run_with_mark(10000u, 0xFFFFFFFFu);
    looper_select(1u);
    tap_stomp();                                 /* loop 2 records from 10000 into the cycle */
    CHECK(g_loop[1].state == LOOP_REC && g_loop[1].top == 38000u);
    run_with_mark(48000u + late, 39000u);        /* its mark on loop 1's (cycle frame 1000) */
    tap_stomp();
    CHECK(g_loop[1].state == LOOP_PLAY && g_loop[1].length == 48000u);
    run_with_mark(2000u, 0xFFFFFFFFu);
}

static void a_late_close_stays_where_it_was_played(void) {
    layered_loops(600u);                         /* 12.5 ms late */
    CHECK(in_time(0) && in_time(1));
    int together, apart;
    count_marks(&together, &apart);
    CHECK(together == 1 && apart == 0);
}

static void stop_all_and_restart_keeps_layers_in_time(void) {
    layered_loops(0u);
    looper_cmd(4u, 0u, 0u, g_tick);              /* stop all */
    run_frames(777u);
    tap_stomp();                                 /* all from the top */
    CHECK(g_loop[0].pos == 0u && g_loop[1].pos == 38000u);
    CHECK(in_time(0) && in_time(1));
    int together, apart;
    count_marks(&together, &apart);
    CHECK(together == 1 && apart == 0);
    layered_loops(900u);                         /* the same after a late close */
    looper_cmd(4u, 0u, 0u, g_tick);
    tap_stomp();
    count_marks(&together, &apart);
    CHECK(together == 1 && apart == 0);
}

static void reverse_at_different_times_stays_on_the_cycle(void) {
    layered_loops(300u);
    looper_cmd(14u, 0u, 1u, g_tick);             /* loop 1 reversed */
    CHECK(in_time(0));
    run_frames(7001u);
    looper_cmd(14u, 1u, 1u, g_tick);             /* loop 2 reversed 7001 frames later */
    CHECK(in_time(0) && in_time(1));
    run_frames(1000u);                           /* past the 8 ms crossfade */
    int together, apart;
    count_marks(&together, &apart);
    CHECK(together == 1 && apart == 0);
    looper_cmd(14u, 0u, 0u, g_tick);             /* and forward again, apart */
    run_frames(12345u);
    looper_cmd(14u, 1u, 0u, g_tick);
    run_frames(1000u);
    count_marks(&together, &apart);
    CHECK(together == 1 && apart == 0);
}

/* Every mode change at odd moments, on loops recorded at odd places, keeps every loop in time;
 * so do stop all and restart. */
static void every_mode_change_keeps_loops_in_time(void) {
    reset();
    tap_stomp(); run_frames(4801u); tap_stomp();                 /* cycle = 4801 frames */
    run_frames(1234u); looper_select(1u); tap_stomp(); run_frames(9700u); tap_stomp();
    run_frames(333u);  looper_select(2u); tap_stomp(); run_frames(4801u * 3u + 2000u); tap_stomp();
    run_frames(5000u);
    CHECK(g_loop[1].length == 9602u && g_loop[2].length == 4801u * 3u);
    uint32_t seed = 12345u;
    int bad = 0;
    for (int step = 0; step < 300; step++) {
        seed = seed * 1103515245u + 12345u;
        uint32_t which = (seed >> 8) % 3u, loop = (seed >> 12) % 4u, n = (seed >> 16) % 3001u;
        if (which < 2u) looper_cmd((uint8_t)(14u + which), (uint8_t)loop, 2u, g_tick);
        else if ((seed >> 20) % 4u == 0u) { looper_cmd(4u, 0u, 0u, g_tick); run_frames(n); tap_stomp(); }
        for (int i = 0; i < LOOP_N; i++) bad += !in_time(i);
        run_frames(n);
        for (int i = 0; i < LOOP_N; i++) bad += !in_time(i);
    }
    CHECK(bad == 0);
}

/* A loop set to reverse while it records lines up once its seam is baked; one stopped while
 * recording lines up at once. */
static void modes_set_while_recording_line_up(void) {
    reset();
    tap_stomp(); run_frames(48000u); tap_stomp();
    run_frames(5000u);
    looper_select(1u); tap_stomp(); run_frames(3000u);
    looper_cmd(14u, 1u, 1u, g_tick);                             /* loop 2: reverse, recording */
    run_frames(44000u); tap_stomp();                             /* early: closes on the grid */
    run_frames(2000u);
    CHECK(g_loop[1].state == LOOP_PLAY && g_loop[1].tail_xfd_len == 0u && g_loop[1].rev && in_time(1));
    looper_select(2u); tap_stomp(); run_frames(3000u);
    looper_cmd(15u, 2u, 1u, g_tick);                             /* loop 3: half speed, recording */
    run_frames(47000u);
    looper_cmd(7u, 2u, 0u, g_tick);                              /* stop loop 3 while recording */
    CHECK(g_loop[2].state == LOOP_MUTE && g_loop[2].length == 48000u && in_time(2));
    run_frames(3333u);
    CHECK(in_time(0) && in_time(1) && in_time(2));
}

/* User report 2026-12-09: a new loop played reversed / at half speed after another loop was
 * changed. Every take starts forward, normal speed, flat, full level; the other loops keep theirs. */
static int fresh(int i) {
    const loop_t *L = &g_loop[i];
    return !L->rev && !L->half && L->level_cc == 127u && L->eq.flat &&
           L->tone_cc[0] == LEQ_FLAT_CC && L->tone_cc[1] == LEQ_FLAT_CC && L->tone_cc[2] == LEQ_FLAT_CC;
}
static void a_new_take_starts_from_scratch(void) {
    reset();
    tap_stomp(); run_frames(48000u); tap_stomp();              /* loop 1 */
    looper_cmd(14u, 0u, 1u, g_tick); looper_cmd(15u, 0u, 1u, g_tick);
    looper_cmd(13u, 0u, 20u, g_tick); looper_cmd(5u, 0u, 70u, g_tick);
    looper_select(1u);                                         /* loop 2, empty, selected: */
    looper_cmd(14u, 4u, 1u, g_tick);                           /* reverse (as ALT + Bass would) */
    looper_tone_knob(2, 0.5f); looper_tone_knob(2, 0.1f);      /* Treble down */
    looper_cmd(14u, SEL_ALL, 1u, g_tick); looper_cmd(13u, SEL_ALL, 30u, g_tick);
    tap_stomp(); run_frames(48000u); tap_stomp();              /* record it */
    CHECK(g_loop[1].state == LOOP_PLAY && fresh(1));
    CHECK(g_loop[0].rev && g_loop[0].half && g_loop[0].level_cc == 70u && g_loop[0].tone_cc[2] == 30u);
    for (float t = 0.5f; t < 0.91f; t += 0.05f) looper_tone_knob(2, t); /* Treble now: loop 2 only */
    CHECK(g_loop[1].tone_cc[2] > LEQ_FLAT_CC && g_loop[0].tone_cc[2] == 30u);
    looper_cmd(10u, 0u, 0u, g_tick);                           /* clear loop 1 */
    CHECK(g_loop[0].state == LOOP_EMPTY && fresh(0));
    looper_select(0u); tap_stomp(); run_frames(48000u); tap_stomp(); /* and record it again */
    CHECK(g_loop[0].state == LOOP_PLAY && fresh(0) && !fresh(1));
}

static void all_loops_modes_skip_empty_loops(void) {
    reset();
    tap_stomp(); run_frames(48000u); tap_stomp();
    looper_cmd(14u, SEL_ALL, 2u, g_tick);                      /* flip all: loop 1 only holds audio */
    looper_cmd(15u, SEL_ALL, 1u, g_tick);
    CHECK(g_loop[0].rev && g_loop[0].half);
    CHECK(!g_loop[1].rev && !g_loop[1].half && !g_loop[2].rev && !g_loop[2].half);
    CHECK(looper_mode_on(SEL_ALL, 0) == 2);
}

static void clearing_an_earlier_loop_reuses_its_sdram_gap(void) {
    reset();
    /* 4 MB mock SDRAM holds ~20.8 s (~1,000,000 frames). Alternating 2 s takes across loops 1 and 2
     * while always keeping the other alive totals 48 s (>2.3x pool) and would exhaust a monotonic
     * bump pointer around take 10. */
    for (int cyc = 0; cyc < 24; cyc++) {
        int cur = cyc & 1;
        int oth = 1 - cur;
        looper_select((uint8_t)cur);
        tap_stomp();
        CHECK(g_loop[cur].state == LOOP_REC);
        if (g_loop[cur].state != LOOP_REC) break;
        run_frames(96000u);
        tap_stomp();
        CHECK(g_loop[cur].state == LOOP_PLAY && g_loop[cur].length == 96000u);
        for (int a = 0; a < LOOP_N; a++) {
            if (g_loop[a].state == LOOP_EMPTY || g_loop[a].length == 0u) continue;
            uint32_t as = g_loop[a].start, ae = as + g_loop[a].length;
            CHECK(ae <= g_pool_frames);
            for (int b = a + 1; b < LOOP_N; b++) {
                if (g_loop[b].state == LOOP_EMPTY || g_loop[b].length == 0u) continue;
                uint32_t bs = g_loop[b].start, be = bs + g_loop[b].length;
                CHECK(ae <= bs || be <= as);
            }
        }
        looper_cmd(10u, (uint8_t)oth, 0u, g_tick);
        g_tick += 20u;
    }
    /* Reported memory % reflects active audio frames, not the high-water mark. */
    looper_send_state();
    uint32_t expected_pct = (96000u * 100u) / g_pool_frames;
    CHECK(g_last_syx_n >= 7 && g_last_syx[6] == expected_pct);
    looper_cmd(10u, SEL_ALL, 0u, g_tick);
    CHECK(g_used == 0u && g_cycle == 0u);
}

static void starting_a_loop_while_another_is_closing_does_not_overlap(void) {
    reset();
    tap_stomp(); run_frames(48000u); tap_stomp();              /* loop 1: 1 s cycle */
    looper_select(1u);
    tap_stomp(); run_frames(24000u);
    looper_select(2u);                                         /* loop 2 keeps recording until close_at=48k */
    CHECK(g_loop[1].state == LOOP_REC && g_loop[1].close_at == 48000u);
    CHECK(g_loop[1].max_end == g_loop[1].start + 48000u);
    looper_cmd(8u, 2u, 0u, g_tick);                            /* loop 3 records silence: overlap would zero loop 2 */
    tap_stomp();                                               /* loop 3 starts recording immediately */
    CHECK(g_loop[2].state == LOOP_REC);
    uint32_t l1_end = g_loop[1].start + g_loop[1].close_at;
    CHECK(g_loop[2].start >= l1_end || g_loop[2].max_end <= g_loop[1].start);
    for (uint32_t k = 0; k < 24000u; k++) { float l = 0.40f, r = -0.40f; looper_sample(&l, &r); }
    CHECK(g_loop[1].state == LOOP_PLAY && g_loop[1].length == 48000u);
    uint32_t l2_s = g_loop[2].start, l2_e = l2_s + g_loop[2].length;
    CHECK(l2_s >= g_loop[1].start + g_loop[1].length || l2_e <= g_loop[1].start);
    /* Sentinel frame written during loop 2's closing half was not zeroed by loop 3. */
    CHECK(g_pool[(g_loop[1].start + 36000u) * 2u] > 10000);
    /* Loop 3 recorded silence cleanly starting at frame 0 (exact boundary past loop 2's max_end). */
    CHECK(g_pool[g_loop[2].start * 2u] == 0);
    CHECK(g_pool[(g_loop[2].start + 12000u) * 2u] == 0);
}

static void recording_refuses_a_gap_smaller_than_the_cycle(void) {
    reset();
    tap_stomp(); run_frames(48000u); tap_stomp();              /* loop 1: 48k cycle */
    looper_select(1u);
    tap_stomp(); run_frames(48000u); tap_stomp();              /* loop 2: 48k */
    uint32_t saved = g_pool_frames;
    g_pool_frames = g_loop[1].start + g_loop[1].length + 24000u; /* only 0.5 cycle left */
    looper_select(2u);
    tap_stomp();
    CHECK(g_loop[2].state == LOOP_EMPTY);
    g_pool_frames = saved;
}

static void recording_in_a_front_gap_respects_max_end(void) {
    reset();
    /* Shrink pool to 4 cycles (192,000 frames) so clearing loop 1 creates a bounded front gap
     * [0, 96000) directly ahead of loop 2 at [96000, 192000). */
    uint32_t saved = g_pool_frames;
    g_pool_frames = 4u * 48000u;
    tap_stomp(); run_frames(96000u); tap_stomp();              /* loop 1: [0, 96000), cycle = 96k */
    looper_select(1u);
    tap_stomp();
    for (uint32_t k = 0; k < 96000u; k++) { float l = 0.50f, r = -0.50f; looper_sample(&l, &r); }
    CHECK(g_loop[1].state == LOOP_PLAY && g_loop[1].start == 96000u && g_loop[1].length == 96000u);
    run_frames(512u);                                          /* finish loop 2's 384-frame seam bake */
    CHECK(g_loop[1].tail_xfd_len == 0u);
    int16_t sentinel = g_pool[96000u * 2u];
    CHECK(sentinel > 5000);
    looper_cmd(10u, 0u, 0u, g_tick);                           /* clear loop 1 -> front gap [0, 96000) */
    looper_select(0u);
    tap_stomp();                                               /* re-record loop 1 in [0, 96000) */
    CHECK(g_loop[0].state == LOOP_REC && g_loop[0].start == 0u && g_loop[0].max_end == 96000u);
    /* Stream past max_end (100,000 > 96,000): must auto-close at 96,000 and never touch loop 2. */
    for (uint32_t k = 0; k < 100000u; k++) { float l = -0.25f, r = 0.25f; looper_sample(&l, &r); }
    CHECK(g_loop[0].state == LOOP_PLAY && g_loop[0].length == 96000u);
    CHECK(g_pool[96000u * 2u] == sentinel);
    g_pool_frames = saved;
}

static void round_cycle_clamps_to_bounded_front_gap(void) {
    reset();
    /* Build a 1.9-cycle bounded front gap [0, 91200) ahead of loop 3 at [91200, 139200) using
     * only real looper transitions (loop 2 stopped early at 0.9 cycles via stop_one). */
    uint32_t saved = g_pool_frames;
    g_pool_frames = 140000u;                                   /* trailing tail after loop 3 = 800 frames */
    tap_stomp(); run_frames(48000u); tap_stomp();              /* loop 1: [0, 48000), cycle = 48k */
    looper_select(1u);
    tap_stomp(); run_frames(43200u);
    looper_cmd(7u, 1u, 0u, g_tick);                            /* loop 2: [48000, 91200) */
    looper_select(2u);
    tap_stomp();
    for (uint32_t k = 0; k < 48000u; k++) { float l = 0.50f, r = -0.50f; looper_sample(&l, &r); }
    tap_stomp();                                               /* loop 3: [91200, 139200) */
    CHECK(g_loop[2].start == 91200u && g_loop[2].length == 48000u);
    run_frames(512u);                                          /* finish loop 3's 384-frame seam bake */
    CHECK(g_loop[2].tail_xfd_len == 0u);
    int16_t sentinel = g_pool[91200u * 2u];
    CHECK(sentinel > 5000);
    looper_cmd(10u, 0u, 0u, g_tick);                           /* clear loops 1 & 2 -> front gap [0, 91200) */
    looper_cmd(10u, 1u, 0u, g_tick);
    looper_select(0u);
    tap_stomp();
    CHECK(g_loop[0].state == LOOP_REC && g_loop[0].start == 0u && g_loop[0].max_end == 91200u);
    /* 1.6 cycles (76,800 frames, opposite sign so any write flips sentinel) would round up to
     * 2 cycles (96k > 91.2k) without max_end clamping; round_cycle must clamp back to 1 cycle. */
    for (uint32_t k = 0; k < 76800u; k++) { float l = -0.25f, r = 0.25f; looper_sample(&l, &r); }
    tap_stomp();
    CHECK(g_loop[0].state == LOOP_PLAY && g_loop[0].length == 48000u);
    CHECK(g_pool[91200u * 2u] == sentinel);
    g_pool_frames = saved;
}

int main(void) {
    struct { const char *name; void (*fn)(void); } tests[] = {
        { "alt_out_of_recording_first_loop_closes_it", alt_out_of_recording_first_loop_closes_it },
        { "alt_out_of_later_loop_closes_on_the_cycle_grid", alt_out_of_later_loop_closes_on_the_cycle_grid },
        { "alt_out_before_cycle_end_finishes_by_itself", alt_out_before_cycle_end_finishes_by_itself },
        { "app_select_while_recording_closes_too", app_select_while_recording_closes_too },
        { "alt_on_idle_loops_only_moves", alt_on_idle_loops_only_moves },
        { "knobs_set_the_selected_loops_tone_without_jumps", knobs_set_the_selected_loops_tone_without_jumps },
        { "volume_turns_a_full_loop_down_from_any_position", volume_turns_a_full_loop_down_from_any_position },
        { "volume_sets_the_selected_loop", volume_sets_the_selected_loop },
        { "tap_loop_is_the_stomp_on_that_loop", tap_loop_is_the_stomp_on_that_loop },
        { "quick_taps_on_different_loops_do_not_stop_all", quick_taps_on_different_loops_do_not_stop_all },
        { "clear_one_loop_leaves_the_others", clear_one_loop_leaves_the_others },
        { "loop_lights_follow_recording_and_playing", loop_lights_follow_recording_and_playing },
        { "all_loops_one_stomp_stops_and_starts_them", all_loops_one_stomp_stops_and_starts_them },
        { "all_loops_hold_clears_them_all", all_loops_hold_clears_them_all },
        { "all_loops_volume_keeps_their_balance", all_loops_volume_keeps_their_balance },
        { "all_loops_from_a_mapped_button", all_loops_from_a_mapped_button },
        { "all_loops_tone_knobs_move_them_together", all_loops_tone_knobs_move_them_together },
        { "loop_eq_bands_shape_the_right_frequencies", loop_eq_bands_shape_the_right_frequencies },
        { "loop_tone_changes_playback_not_the_recording", loop_tone_changes_playback_not_the_recording },
        { "state_report_carries_each_loops_tone", state_report_carries_each_loops_tone },
        { "reverse_plays_the_loop_backwards", reverse_plays_the_loop_backwards },
        { "half_speed_takes_twice_as_long_an_octave_down", half_speed_takes_twice_as_long_an_octave_down },
        { "reverse_waits_for_the_seam_and_restarts_from_the_end", reverse_waits_for_the_seam_and_restarts_from_the_end },
        { "all_loops_flip_together", all_loops_flip_together },
        { "alt_held_knobs_set_direction_and_speed", alt_held_knobs_set_direction_and_speed },
        { "state_report_carries_each_loops_modes", state_report_carries_each_loops_modes },
        { "a_late_close_stays_where_it_was_played", a_late_close_stays_where_it_was_played },
        { "stop_all_and_restart_keeps_layers_in_time", stop_all_and_restart_keeps_layers_in_time },
        { "reverse_at_different_times_stays_on_the_cycle", reverse_at_different_times_stays_on_the_cycle },
        { "every_mode_change_keeps_loops_in_time", every_mode_change_keeps_loops_in_time },
        { "modes_set_while_recording_line_up", modes_set_while_recording_line_up },
        { "a_new_take_starts_from_scratch", a_new_take_starts_from_scratch },
        { "all_loops_modes_skip_empty_loops", all_loops_modes_skip_empty_loops },
        { "clearing_an_earlier_loop_reuses_its_sdram_gap", clearing_an_earlier_loop_reuses_its_sdram_gap },
        { "starting_a_loop_while_another_is_closing_does_not_overlap", starting_a_loop_while_another_is_closing_does_not_overlap },
        { "recording_refuses_a_gap_smaller_than_the_cycle", recording_refuses_a_gap_smaller_than_the_cycle },
        { "recording_in_a_front_gap_respects_max_end", recording_in_a_front_gap_respects_max_end },
        { "round_cycle_clamps_to_bounded_front_gap", round_cycle_clamps_to_bounded_front_gap },
    };
    int bad = 0;
    for (size_t i = 0; i < sizeof tests / sizeof tests[0]; i++) {
        g_failed = 0;
        tests[i].fn();
        printf("%s %s\n", g_failed ? "FAIL" : "ok  ", tests[i].name);
        bad += g_failed;
    }
    printf("%d/%zu passed\n", (int)(sizeof tests / sizeof tests[0]) - bad, sizeof tests / sizeof tests[0]);
    return bad ? 1 : 0;
}
