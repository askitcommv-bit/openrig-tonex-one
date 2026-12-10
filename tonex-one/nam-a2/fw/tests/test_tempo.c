/* Tap tempo and tempo sync on the pedal (tempo.h, fx_curves.h; v1.3.52). */
#include <assert.h>
#include <math.h>
#include <stdio.h>
#include "../tempo.h"

/* The rule OpenRig's app used while tap tempo lived there: 2 taps give a tempo. */
static void two_taps_give_a_tempo(void) {
    tempo_tap_t t = {0};
    assert(tempo_tap(&t, 1000u) == 0u); /* one tap: nothing yet */
    assert(tempo_tap(&t, 1500u) == 1200u); /* 500 ms = 120 BPM */
    assert(tempo_tap(&t, 2000u) == 1200u);
}

static void taps_average_the_last_five(void) {
    tempo_tap_t t = {0};
    uint32_t now = 0;
    /* 600 ms gaps (100 BPM) for a while, then 400 ms (150 BPM): the old gaps leave the window */
    for (int i = 0; i < 6; i++) { (void)tempo_tap(&t, now); now += 600u; }
    assert(tempo_tap(&t, now) == 1000u);
    uint16_t bpm = 0;
    for (int i = 0; i < 4; i++) { now += 400u; bpm = tempo_tap(&t, now); }
    assert(bpm == 1500u); /* 4 gaps of 400 ms = the whole window */
    /* uneven taps average: 480 + 520 = 1000 ms over 2 gaps -> 120 BPM */
    tempo_tap_t u = {0};
    (void)tempo_tap(&u, 0u); (void)tempo_tap(&u, 480u);
    assert(tempo_tap(&u, 1000u) == 1200u);
}

static void a_long_gap_starts_again(void) {
    tempo_tap_t t = {0};
    (void)tempo_tap(&t, 0u);
    assert(tempo_tap(&t, 500u) == 1200u);
    /* 2.5 s later: a new count, the old taps don't drag the tempo */
    assert(tempo_tap(&t, 3000u) == 0u);
    assert(tempo_tap(&t, 3750u) == 800u); /* 750 ms = 80 BPM */
}

static void out_of_range_gaps_dont_count(void) {
    tempo_tap_t t = {0};
    (void)tempo_tap(&t, 0u);
    assert(tempo_tap(&t, 100u) == 0u);   /* a 100 ms bounce isn't a beat */
    assert(tempo_tap(&t, 600u) == 1200u); /* 500 ms counts, the bounce doesn't */
    /* 0.15 s exactly is out (the app's > 0.15 s), just over is in and clamps to 240 BPM */
    tempo_tap_t u = {0};
    (void)tempo_tap(&u, 0u);
    assert(tempo_tap(&u, 150u) == 0u);
    tempo_tap_t v = {0};
    (void)tempo_tap(&v, 0u);
    assert(tempo_tap(&v, 151u) == 2400u);
    /* slow taps clamp at 40 BPM: 1.9 s = 31.6 BPM */
    tempo_tap_t w = {0};
    (void)tempo_tap(&w, 0u);
    assert(tempo_tap(&w, 1900u) == 400u);
}

static void the_ms_clock_may_wrap(void) {
    tempo_tap_t t = {0};
    (void)tempo_tap(&t, 0xFFFFFF00u);
    assert(tempo_tap(&t, 0xFFFFFF00u + 500u) == 1200u); /* across the wrap */
}

static void divisions_match_the_app(void) {
    /* TempoSubdiv::delay_ms at 120 BPM: 1/4 500, 1/8d 375, 1/8 250, 1/8t 166.7, 1/2 1000 */
    assert(fabsf(tempo_div_ms(TEMPO_QUARTER, 1200u) - 500.0f) < 0.01f);
    assert(fabsf(tempo_div_ms(TEMPO_DOTTED8, 1200u) - 375.0f) < 0.01f);
    assert(fabsf(tempo_div_ms(TEMPO_EIGHTH, 1200u) - 250.0f) < 0.01f);
    assert(fabsf(tempo_div_ms(TEMPO_TRIPLET8, 1200u) - 166.667f) < 0.01f);
    assert(fabsf(tempo_div_ms(TEMPO_HALF, 1200u) - 1000.0f) < 0.01f);
    /* lfo_hz: 1/2 = bps / 2, 1/4 = bps, 1/8d = bps * 4/3, 1/8 = 2 bps, 1/8t = 3 bps */
    assert(fabsf(tempo_div_hz(TEMPO_HALF, 1200u) - 1.0f) < 0.001f);
    assert(fabsf(tempo_div_hz(TEMPO_QUARTER, 1200u) - 2.0f) < 0.001f);
    assert(fabsf(tempo_div_hz(TEMPO_DOTTED8, 1200u) - 8.0f / 3.0f) < 0.001f);
    assert(fabsf(tempo_div_hz(TEMPO_EIGHTH, 1200u) - 4.0f) < 0.001f);
    assert(fabsf(tempo_div_hz(TEMPO_TRIPLET8, 1200u) - 6.0f) < 0.001f);
    /* BPM out of range is clamped like the app's 40..240 */
    assert(fabsf(tempo_div_ms(TEMPO_QUARTER, 0u) - 1500.0f) < 0.01f);
    assert(fabsf(tempo_div_ms(TEMPO_QUARTER, 9999u) - 250.0f) < 0.01f);
    assert(tempo_div_valid(9u) == TEMPO_FREE && tempo_div_valid(TEMPO_HALF) == TEMPO_HALF);
}

/* The chosen p0 is the closest one: no other p0 lands nearer the target. */
static void check_closest(uint8_t kind, uint8_t sub, int sdram, float target) {
    uint8_t p = tempo_p0_for(kind, sub, sdram, target);
    float best = fabsf(tempo_curve(kind, sub, sdram, p) - target);
    for (int q = 0; q < 128; q++) assert(best <= fabsf(tempo_curve(kind, sub, sdram, (uint8_t)q) - target) + 1e-4f);
}

static void p0_is_the_closest_on_every_curve(void) {
    for (float ms = 10.0f; ms < 2100.0f; ms += 7.3f) {
        for (uint8_t sub = 0; sub <= 6; sub++) { check_closest(TEMPO_KIND_DELAY, sub, 1, ms); check_closest(TEMPO_KIND_DELAY, sub, 0, ms); }
    }
    for (float hz = 0.05f; hz < 12.0f; hz += 0.037f) {
        for (uint8_t sub = 0; sub <= 5; sub++) { check_closest(TEMPO_KIND_MOD, sub, 1, hz); check_closest(TEMPO_KIND_MOD2, sub, 1, hz); }
    }
}

static void synced_blocks_land_on_the_beat(void) {
    /* Ping Pong (sub 1) with the SDRAM delays, 1/4 at 120 BPM: the p0 whose time is nearest 500 ms */
    uint8_t p = tempo_block_p0(TEMPO_KIND_DELAY, 1u, 1, TEMPO_QUARTER, 1200u);
    assert(fabsf(fx_curve_delay_ms(1u, p, 1) - 500.0f) < 15.0f);
    /* a faster tempo gives a shorter delay */
    assert(tempo_block_p0(TEMPO_KIND_DELAY, 1u, 1, TEMPO_QUARTER, 1400u) < p);
    /* Slapback only reaches 150 ms: a long division stops at its end */
    assert(tempo_block_p0(TEMPO_KIND_DELAY, FX_DLY_SLAPBACK, 1, TEMPO_HALF, 1200u) == 127u);
    /* without SDRAM the delay tops out at 435 ms: 1/8 at 120 = 250 ms fits */
    p = tempo_block_p0(TEMPO_KIND_DELAY, 0u, 0, TEMPO_EIGHTH, 1200u);
    assert(fabsf(fx_curve_delay_ms(0u, p, 0) - 250.0f) < 2.0f);
    /* Pitch Vibrato (Mod mode 4) has a wider range than Chorus: same Hz, smaller p0 */
    assert(tempo_block_p0(TEMPO_KIND_MOD, 4u, 1, TEMPO_EIGHTH, 1200u) < tempo_block_p0(TEMPO_KIND_MOD, 0u, 1, TEMPO_EIGHTH, 1200u));
    /* Rotary's Rate is its horn: 2 Hz (1/4 at 120) sits low on its 0.8..8 Hz range */
    p = tempo_block_p0(TEMPO_KIND_MOD2, FX_MOD2_ROTARY, 1, TEMPO_QUARTER, 1200u);
    assert(fabsf(fx_curve_rotary_horn_hz(p) - 2.0f) < 0.03f);
}

/* fx_curves.h is the DSP's own maths (fx.c calls it): the values the DSP always had. */
static void curves_keep_the_old_values(void) {
    assert(fx_curve_delay_ms(5u, 0u, 1) == 35.0f && fabsf(fx_curve_delay_ms(5u, 127u, 1) - 150.0f) < 0.001f);
    assert(fx_curve_delay_ms(0u, 0u, 1) == 20.0f && fabsf(fx_curve_delay_ms(0u, 127u, 1) - 2000.0f) < 0.01f);
    assert(fabsf(fx_curve_delay_ms(0u, 64u, 1) - 621.8f) < 0.5f);
    assert(fx_curve_delay_ms(0u, 0u, 0) == 40.0f && fabsf(fx_curve_delay_ms(0u, 127u, 0) - 435.0f) < 0.01f);
    assert(fabsf(fx_curve_mod_hz(0u, 127u) - 5.62f) < 0.001f && fabsf(fx_curve_mod_hz(4u, 127u) - 8.62f) < 0.001f);
    assert(fabsf(fx_curve_mod2_hz(0u, 127u) - 6.65f) < 0.001f && fabsf(fx_curve_mod2_hz(3u, 127u) - 10.65f) < 0.001f);
    assert(fabsf(fx_curve_mod2_hz(FX_MOD2_ROTARY, 127u) - 8.0f) < 0.001f);
}

int main(void) {
    two_taps_give_a_tempo();
    taps_average_the_last_five();
    a_long_gap_starts_again();
    out_of_range_gaps_dont_count();
    the_ms_clock_may_wrap();
    divisions_match_the_app();
    p0_is_the_closest_on_every_curve();
    synced_blocks_land_on_the_beat();
    curves_keep_the_old_values();
    printf("test_tempo: all passed\n");
    return 0;
}
