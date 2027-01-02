/* Host unit tests for 24-PPQN external MIDI Clock follower (fw/midi_clock.h, v1.4.45, GitHub #193). */
#include <assert.h>
#include <math.h>
#include <stdint.h>
#include <stdio.h>
#include "../midi_clock.h"

static void run_steady_bpm(double bpm, uint16_t expected_x10, uint32_t start_us) {
    midi_clock_t mc;
    midi_clock_reset(&mc);
    uint16_t bpm_x10 = 0u;
    uint8_t beat_one = 0u;
    double step_us = 60000000.0 / (bpm * 24.0);

    int updates = 0;
    for (int k = 0; k < 48; k++) {
        uint32_t now_us = start_us + (uint32_t)llround((double)k * step_us);
        if (midi_clock_feed(&mc, MIDI_RT_CLOCK, now_us, &bpm_x10, &beat_one)) {
            updates++;
        }
        assert(beat_one == 0u);
    }
    assert(updates > 0);
    assert(mc.bpm_x10 == expected_x10);
    assert(bpm_x10 == expected_x10);
}

static void test_steady_tempos(void) {
    run_steady_bpm(120.0, 1200u, 1000u);
    run_steady_bpm(95.0,   950u, 5000u);
    run_steady_bpm(180.0, 1800u, 9000u);
    run_steady_bpm(128.5, 1285u, 0u);
    /* Clamping at TEMPO_X10_MIN (40 BPM) and TEMPO_X10_MAX (240 BPM) */
    run_steady_bpm(30.0,  400u, 0u);  /* dt = 83,333 us (valid, clamps to 40.0 BPM) */
    run_steady_bpm(260.0, 2400u, 0u); /* dt = 9,615 us (valid, clamps to 240.0 BPM) */
}

static void test_transport_start_continue_stop(void) {
    midi_clock_t mc;
    midi_clock_reset(&mc);
    uint16_t bpm_x10 = 0u;
    uint8_t beat_one = 0u;
    const double step_120 = 60000000.0 / (120.0 * 24.0);

    /* 0xFA Start pulses Beat One immediately, starts transport, resets tick_in_beat */
    assert(midi_clock_feed(&mc, MIDI_RT_START, 1000u, &bpm_x10, &beat_one) == 0);
    assert(beat_one == 1u);
    assert(mc.running == 1u && mc.tick_in_beat == 0u);

    /* Feed 30 ticks at 120 BPM: Beat One must NOT pulse again mid-phrase (only on 0xFA) */
    for (int k = 0; k < 30; k++) {
        uint32_t t = 1000u + (uint32_t)llround((double)k * step_120);
        (void)midi_clock_feed(&mc, MIDI_RT_CLOCK, t, &bpm_x10, &beat_one);
        assert(beat_one == 0u);
    }
    assert(mc.bpm_x10 == 1200u);
    assert(mc.tick_in_beat == 6u); /* 30 % 24 == 6 */

    /* 0xFC Stop clears running and window, leaves last BPM intact with zero glitch */
    assert(midi_clock_feed(&mc, MIDI_RT_STOP, 700000u, &bpm_x10, &beat_one) == 0);
    assert(beat_one == 0u);
    assert(mc.running == 0u);
    assert(mc.bpm_x10 == 1200u);
    assert(mc.win_cnt == 0u && mc.have_last == 0u);

    /* 0xFB Continue resumes running and preserves tick_in_beat without pulsing Beat One */
    assert(midi_clock_feed(&mc, MIDI_RT_CONTINUE, 800000u, &bpm_x10, &beat_one) == 0);
    assert(beat_one == 0u);
    assert(mc.running == 1u);
    assert(mc.tick_in_beat == 6u);
}

static void test_uint32_wraparound(void) {
    /* Start 100 ms before UINT32_MAX so timestamps wrap across 0xFFFFFFFF -> 0x00000000 */
    run_steady_bpm(120.0, 1200u, 0xFFFE7960u);
    run_steady_bpm(95.0,   950u, 0xFFFF0000u);
}

static void test_jittered_usb_packets(void) {
    midi_clock_t mc;
    midi_clock_reset(&mc);
    uint16_t bpm_x10 = 0u;
    uint8_t beat_one = 0u;
    const double step_120 = 60000000.0 / (120.0 * 24.0);
    /* Period-7 jitter (coprime to 24-tick window) with +/-1.2 ms USB FS / host jitter */
    static const int jitter[7] = { -1100, 900, -700, 1200, -800, 600, -1000 };

    int post_lock_updates = 0;
    for (int k = 0; k < 120; k++) {
        int32_t j = jitter[k % 7];
        uint32_t t = 10000u + (uint32_t)((int64_t)llround((double)k * step_120) + j);
        if (midi_clock_feed(&mc, MIDI_RT_CLOCK, t, &bpm_x10, &beat_one) && k >= 24) {
            post_lock_updates++;
        }
    }
    /* Telescoping window + hysteresis holds 120.0 BPM within +/-0.5 BPM with 0 post-lock chatter */
    assert(mc.bpm_x10 >= 1195u && mc.bpm_x10 <= 1205u);
    assert(post_lock_updates == 0);
}

static void stop_manual_edit_then_restart_same_bpm_resyncs(void) {
    midi_clock_t mc;
    midi_clock_reset(&mc);
    uint16_t bpm_x10 = 0u;
    uint8_t beat_one = 0u;
    const double step_120 = 60000000.0 / (120.0 * 24.0);

    /* Lock at 120.0 BPM */
    uint32_t t = 1000u;
    for (int k = 0; k < 24; k++) {
        t = 1000u + (uint32_t)llround((double)k * step_120);
        (void)midi_clock_feed(&mc, MIDI_RT_CLOCK, t, &bpm_x10, &beat_one);
    }
    assert(mc.locked == 1u && mc.bpm_x10 == 1200u);

    /* 0xFC Stop clears locked while preserving mc.bpm_x10 */
    t += 50000u;
    assert(midi_clock_feed(&mc, MIDI_RT_STOP, t, &bpm_x10, &beat_one) == 0);
    assert(mc.locked == 0u && mc.bpm_x10 == 1200u);

    /* Simulate user manually changing external DSP BPM to 95.0 while clock is stopped */
    uint16_t external_dsp_bpm = 950u;

    /* 0xFA Start + 0xF8 at the exact same 120.0 BPM must emit an update to resync external DSP */
    t += 500000u;
    assert(midi_clock_feed(&mc, MIDI_RT_START, t, &bpm_x10, &beat_one) == 0);
    assert(beat_one == 1u && mc.locked == 0u);

    int resynced = 0;
    uint32_t base = t;
    for (int k = 0; k < 12; k++) {
        t = base + (uint32_t)llround((double)k * step_120);
        if (midi_clock_feed(&mc, MIDI_RT_CLOCK, t, &bpm_x10, &beat_one)) {
            external_dsp_bpm = bpm_x10;
            resynced = 1;
        }
    }
    assert(resynced == 1);
    assert(external_dsp_bpm == 1200u);
    assert(mc.locked == 1u && mc.bpm_x10 == 1200u);
}

static void test_genuine_tempo_shift(void) {
    midi_clock_t mc;
    midi_clock_reset(&mc);
    uint16_t bpm_x10 = 0u;
    uint8_t beat_one = 0u;
    const double step_120 = 60000000.0 / (120.0 * 24.0);
    const double step_125 = 60000000.0 / (125.0 * 24.0);

    /* Lock at 120.0 BPM */
    uint32_t t = 1000u;
    for (int k = 0; k < 30; k++) {
        t = 1000u + (uint32_t)llround((double)k * step_120);
        (void)midi_clock_feed(&mc, MIDI_RT_CLOCK, t, &bpm_x10, &beat_one);
    }
    assert(mc.locked == 1u && mc.bpm_x10 == 1200u);

    /* Shift cleanly to 125.0 BPM: must start tracking within a few ticks and settle at 125.0 */
    uint32_t base = t;
    int first_shift_tick = -1;
    for (int k = 1; k <= 30; k++) {
        t = base + (uint32_t)llround((double)k * step_125);
        if (midi_clock_feed(&mc, MIDI_RT_CLOCK, t, &bpm_x10, &beat_one)) {
            if (first_shift_tick < 0) first_shift_tick = k;
        }
    }
    assert(first_shift_tick > 0 && first_shift_tick <= 6);
    assert(mc.bpm_x10 >= 1247u && mc.bpm_x10 <= 1253u);
}

static void test_out_of_range_rejection(void) {
    midi_clock_t mc;
    midi_clock_reset(&mc);
    uint16_t bpm_x10 = 0u;
    uint8_t beat_one = 0u;
    const double step_120 = 60000000.0 / (120.0 * 24.0);

    /* Lock at 120 BPM */
    uint32_t t = 1000u;
    for (int k = 0; k < 30; k++) {
        t = 1000u + (uint32_t)llround((double)k * step_120);
        (void)midi_clock_feed(&mc, MIDI_RT_CLOCK, t, &bpm_x10, &beat_one);
    }
    assert(mc.bpm_x10 == 1200u);

    /* Implausible fast glitch (< 8000 us, > 312 BPM): resets window, keeps 120.0 BPM */
    t += 500u;
    assert(midi_clock_feed(&mc, MIDI_RT_CLOCK, t, &bpm_x10, &beat_one) == 0);
    assert(mc.win_cnt == 0u && mc.locked == 0u && mc.bpm_x10 == 1200u);

    /* Timeout gap (> 100000 us, < 25 BPM): resets window, keeps 120.0 BPM */
    t += 250000u;
    assert(midi_clock_feed(&mc, MIDI_RT_CLOCK, t, &bpm_x10, &beat_one) == 0);
    assert(mc.win_cnt == 0u && mc.locked == 0u && mc.bpm_x10 == 1200u);

    /* Re-locks cleanly at 150 BPM after recovery (fast lock in 6 intervals) */
    const double step_150 = 60000000.0 / (150.0 * 24.0);
    uint32_t base = t;
    for (int k = 1; k <= 24; k++) {
        t = base + (uint32_t)llround((double)k * step_150);
        (void)midi_clock_feed(&mc, MIDI_RT_CLOCK, t, &bpm_x10, &beat_one);
    }
    assert(mc.bpm_x10 == 1500u);

    /* Unknown real-time status (0xFE Active Sensing) is ignored safely */
    assert(midi_clock_feed(&mc, 0xFEu, t + 100u, &bpm_x10, &beat_one) == 0);
    assert(mc.bpm_x10 == 1500u && beat_one == 0u);
}

int main(void) {
    test_steady_tempos();
    test_transport_start_continue_stop();
    test_uint32_wraparound();
    test_jittered_usb_packets();
    stop_manual_edit_then_restart_same_bpm_resyncs();
    test_genuine_tempo_shift();
    test_out_of_range_rejection();
    printf("test_midi_clock: all passed\n");
    return 0;
}
