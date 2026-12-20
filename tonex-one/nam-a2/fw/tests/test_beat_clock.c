/* Host unit tests for the exact beat clock + Beat One (v1.4.7, #141).
 * Parameterized by DSP_BLOCK_SIZE (runs cleanly at both 48 and 24). */
#include <math.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#include "../fx.h"
#include "../dsp.h"
#include "../tempo.h"
#include "../fx_curves.h"

int g_ext_itcm = 1;
static uint8_t g_fake_sdram[4u * 1024u * 1024u];
static size_t  g_sdram_off = 0u;
int    sdram_ok(void) { return 1; }
size_t sdram_bytes_free(void) { return sizeof(g_fake_sdram) - g_sdram_off; }
void  *sdram_alloc(size_t n) {
    n = (n + 31u) & ~(size_t)31u;
    if (g_sdram_off + n > sizeof(g_fake_sdram)) return NULL;
    void *p = &g_fake_sdram[g_sdram_off];
    g_sdram_off += n;
    return p;
}
int cold_code_ready(void) { return 1; }

#include "../tuner.h"
static tuner_state_t g_ts_stub;
const tuner_state_t *tuner_state(void) { return &g_ts_stub; }
float tuner_tracked_hz(void) { return 0.0f; }

#include "../comp.c"
#include "../acoustic.c"
#include "../feedback.c"
#include "../dyneq.c"
#include "../fx_plate.c"
#include "../fx_spring.c"
#include "../fx.c"
#include "../fx_v16.c"

static int g_checks = 0;
static int g_fails  = 0;

#define CHECK(cond, msg) do { \
    g_checks++; \
    if (!(cond)) { \
        fprintf(stderr, "FAIL [%s:%d]: %s\n", __FILE__, __LINE__, msg); \
        g_fails++; \
    } \
} while (0)

static void test_inc_accuracy(void) {
    const double max_ppm = (DSP_BLOCK_SIZE <= 12) ? 18.0 : 10.0;
    for (uint32_t bpm = 400u; bpm <= 2400u; bpm += 10u) {
        uint32_t inc = beat_clock_inc((uint16_t)bpm);
        double exact = ((double)bpm * (double)DSP_BLOCK_SIZE * 4294967296.0) / 691200000.0;
        double err_ppm = fabs((double)inc - exact) / exact * 1e6;
        CHECK(fabs((double)inc - exact) <= 0.500001 && err_ppm < max_ppm, "beat_clock_inc nearest-int within ppm bound");
    }
    const uint8_t divs[6] = {
        TEMPO_QUARTER, TEMPO_DOTTED8, TEMPO_EIGHTH, TEMPO_TRIPLET8, TEMPO_HALF, TEMPO_SIXTEENTH
    };
    for (int i = 0; i < 6; i++) {
        uint8_t c = beat_clock_cycles(divs[i]);
        CHECK(c > 0u && (c % 4u) == 0u, "beat_clock_cycles divisible by 4 for slicer");
    }
}

static void test_fx_reset_host(void) {
    memset(&g_rev_ram, 0, sizeof(g_rev_ram));
    memset(g_slot_fx, 0, sizeof(g_slot_fx));
    for (int i = 0; i < FX_ASSIGNABLE_SLOTS; i++) {
        g_slot_fx[i].gate_gain = 1.0f;
    }
    g_mod1_pool_idx = 1u;   /* use DTCM REVRAM->mod_b_* on host */
    g_rotary_pool_idx = 1u; /* use DTCM REVRAM->mod2_b_* on host */
    g_beat_phase = 0u;
    g_beat_held = 0u;
    memset(g_fx_beat_cycles, 0, sizeof(g_fx_beat_cycles));
}

static void test_trem_sync_2min(void) {
    const uint16_t bpms[5] = { 400u, 735u, 1130u, 1281u, 2400u };
    const uint8_t divs[6] = {
        TEMPO_QUARTER, TEMPO_DOTTED8, TEMPO_EIGHTH, TEMPO_TRIPLET8, TEMPO_HALF, TEMPO_SIXTEENTH
    };
    const double sr = 48000.0;
    const int total_samples = 120 * 48000;
    const int max_blocks = total_samples / DSP_BLOCK_SIZE;

    for (int bi = 0; bi < 5; bi++) {
        uint16_t bpm = bpms[bi];
        for (int di = 0; di < 6; di++) {
            uint8_t div = divs[di];
            uint8_t cyc = beat_clock_cycles(div);
            double period_s = 60.0 / ((double)bpm / 10.0) * (24.0 / (double)cyc);
            double period_smp = period_s * sr;

            test_fx_reset_host();
            g_beat_inc = beat_clock_inc(bpm);
            g_fx_beat_cycles[9] = cyc;
            uint8_t ep[4] = { 127u, 0u, 0u, 0u }; /* square shape */
            fx_set_ext_p(9, ep);
            fx_beat_one();

            fx_block_t b = { 1u, 3u, { 64u, 127u, 127u, 0u } };
            float l[DSP_BLOCK_SIZE], r[DSP_BLOCK_SIZE];
            double max_err_ms = 0.0;
            int prev_on = -1;
            int edges = 0;

            for (int blk = 0; blk < max_blocks; blk++) {
                for (int i = 0; i < DSP_BLOCK_SIZE; i++) { l[i] = 1.0f; r[i] = 1.0f; }
                fx_process_mod2(9, l, r, &b);
                fx_beat_tick();
                for (int i = 0; i < DSP_BLOCK_SIZE; i++) {
                    int on = (l[i] > 0.5f) ? 1 : 0;
                    if (prev_on == 0 && on == 1) {
                        int smp = blk * DSP_BLOCK_SIZE + i;
                        double beats = (double)smp / period_smp;
                        double err_smp = fabs(beats - floor(beats + 0.5)) * period_smp;
                        double err_ms = err_smp * 1000.0 / sr;
                        if (err_ms > max_err_ms) max_err_ms = err_ms;
                        edges++;
                    }
                    prev_on = on;
                }
            }
            CHECK(edges > 10 && max_err_ms < 3.0, "tremolo Beat One stays within 3 ms over 2 minutes");
        }
    }
    /* Verify TEMPO_FREE drifts by > 4800 samples over 2 minutes at 113.0 BPM */
    {
        uint16_t bpm = 1130u;
        uint8_t p0 = tempo_block_p0(TEMPO_KIND_MOD2, 3u, 1, TEMPO_QUARTER, bpm);
        float hz_free = fx_curve_mod2_hz(3u, p0);
        double hz_exact = (double)bpm / 600.0;
        double phase_drift_cycles = fabs((double)hz_free - hz_exact) * 120.0;
        double drift_smp = phase_drift_cycles * (sr / hz_exact);
        CHECK(drift_smp > 4800.0, "TEMPO_FREE drifts > 4800 samples over 2 minutes at 113.0 BPM");
    }
}

static void test_trem_peak_on_beat_one(void) {
    const uint8_t shapes[6] = { 0u, 1u, 32u, 64u, 96u, 127u };
    const int settle_blocks = (6 * 48) / DSP_BLOCK_SIZE;
    const int win_blocks = (10 * 48) / DSP_BLOCK_SIZE; /* 1 full 100 Hz cycle */
    const int half_beat_blocks = (12000) / DSP_BLOCK_SIZE; /* 0.25 s at 120 BPM */

    for (int mode = 3; mode <= 4; mode++) {
        for (int si = 0; si < 6; si++) {
            test_fx_reset_host();
            g_beat_inc = beat_clock_inc(1200u);
            g_fx_beat_cycles[9] = beat_clock_cycles(TEMPO_QUARTER);
            uint8_t ep[4] = { shapes[si], 0u, 0u, 0u };
            fx_set_ext_p(9, ep);
            fx_beat_one();

            fx_block_t b = { 1u, (uint8_t)mode, { 64u, 127u, 127u, 0u } };
            float l[DSP_BLOCK_SIZE], r[DSP_BLOCK_SIZE];
            float beat_pk = 0.0f, off_pk = 0.0f;

            for (int blk = 0; blk < half_beat_blocks + settle_blocks + win_blocks; blk++) {
                for (int i = 0; i < DSP_BLOCK_SIZE; i++) {
                    /* Low-frequency sine for harmonic tremolo so LP band dominates */
                    float s = (mode == 4) ? sinf(2.0f * 3.14159265f * 100.0f * (float)(blk * DSP_BLOCK_SIZE + i) / 48000.0f) : 1.0f;
                    l[i] = s; r[i] = s;
                }
                fx_process_mod2(9, l, r, &b);
                fx_beat_tick();
                if (blk >= settle_blocks && blk < settle_blocks + win_blocks) {
                    for (int i = 0; i < DSP_BLOCK_SIZE; i++) {
                        float a = fabsf(l[i]);
                        if (a > beat_pk) beat_pk = a;
                    }
                } else if (blk >= half_beat_blocks + settle_blocks && blk < half_beat_blocks + settle_blocks + win_blocks) {
                    for (int i = 0; i < DSP_BLOCK_SIZE; i++) {
                        float a = fabsf(l[i]);
                        if (a > off_pk) off_pk = a;
                    }
                }
            }
            CHECK(beat_pk > 0.7f && off_pk < 0.35f, "tremolo peaks on Beat One and dips on off-beat");
        }
    }
}

static void test_non_trem_no_phase_jump(void) {
    test_fx_reset_host();
    g_beat_inc = beat_clock_inc(1200u);
    g_fx_beat_cycles[4] = beat_clock_cycles(TEMPO_QUARTER);
    g_fx_beat_cycles[9] = beat_clock_cycles(TEMPO_QUARTER);

    /* Advance Mod1 Chorus & Mod2 Phaser/Rotary and ensure fx_beat_one() does not reset phase */
    fx_block_t b_cho = { 1u, 0u, { 64u, 80u, 80u, 0u } };
    fx_block_t b_ph  = { 1u, 0u, { 64u, 80u, 80u, 0u } };
    fx_block_t b_rot = { 1u, 5u, { 64u, 80u, 80u, 0u } };
    float l[DSP_BLOCK_SIZE] = { 0 }, r[DSP_BLOCK_SIZE] = { 0 };
    for (int i = 0; i < 10; i++) {
        g_mod1_pool_idx = 1u;
        fx_process_mod(4, l, r, &b_cho);
        fx_process_mod2(9, l, r, &b_ph);
        fx_beat_tick();
    }
    uint32_t ph_cho = slot_st(4)->mod_phase;
    uint32_t ph_ph  = slot_st(9)->mod2_phase;
    fx_beat_one();
    g_mod1_pool_idx = 1u;
    fx_process_mod(4, l, r, &b_cho);
    fx_process_mod2(9, l, r, &b_ph);
    CHECK(slot_st(4)->mod_phase > ph_cho, "chorus does not jump back to 0 on Beat One");
    CHECK(slot_st(9)->mod2_phase > ph_ph, "phaser does not jump back to 0 on Beat One");

    g_rotary_pool_idx = 1u;
    fx_process_mod2(9, l, r, &b_rot);
    uint32_t ph_rot = slot_st(9)->mod2_phase;
    fx_beat_one();
    g_rotary_pool_idx = 1u;
    fx_process_mod2(9, l, r, &b_rot);
    CHECK(slot_st(9)->mod2_phase > ph_rot, "rotary does not jump back to 0 on Beat One");
}

static void test_slicer_beat_one(void) {
    fx_v16_reset_all();
    g_beat_inc = beat_clock_inc(1200u);
    g_fx_beat_cycles[9] = beat_clock_cycles(TEMPO_QUARTER);
    uint8_t ep[4] = { 127u, 0u, 0u, 0u };
    fx_v16_set_ext_p(9, ep);

    fx_block_t b = { 1u, FX_MOD2_SLICER, { 64u, 127u, 127u, 0u } };
    float l[DSP_BLOCK_SIZE], r[DSP_BLOCK_SIZE];
    /* Move phase away from 0, then hit Beat One */
    g_beat_phase = 0x55555555u;
    fx_beat_one();
    for (int i = 0; i < DSP_BLOCK_SIZE; i++) { l[i] = 1.0f; r[i] = 1.0f; }
    fx_v16_process_slicer(9, l, r, &b);
    CHECK(l[0] > 0.2f && g_v16->slicer[9].phase > 0.0f && g_v16->slicer[9].phase < 0.05f,
          "slicer locks to step 0 on Beat One");
}

static void test_slicer_unlocked_sync_2min(void) {
    const uint16_t bpms[2] = { 1200u, 1130u };
    const double sr = 48000.0;
    const int total_samples = 120 * 48000;
    const int max_blocks = total_samples / DSP_BLOCK_SIZE;

    for (int bi = 0; bi < 2; bi++) {
        uint16_t bpm = bpms[bi];
        double bar_s = (60.0 / ((double)bpm / 10.0)) * 4.0;
        double bar_smp = bar_s * sr;

        fx_v16_reset_all();
        g_beat_inc = beat_clock_inc(bpm);
        g_fx_beat_cycles[9] = beat_clock_cycles(TEMPO_QUARTER);
        fx_beat_free(); /* unlocked free-running exact tempo */
        uint8_t ep[4] = { 127u, 0u, 0u, 0u };
        fx_v16_set_ext_p(9, ep);

        fx_block_t b = { 1u, FX_MOD2_SLICER, { 64u, 127u, 127u, 0u } };
        float l[DSP_BLOCK_SIZE], r[DSP_BLOCK_SIZE];
        uint32_t prev_ph = 0u;
        double max_err_ms = 0.0;
        int wraps = 0;

        for (int blk = 0; blk < max_blocks; blk++) {
            for (int i = 0; i < DSP_BLOCK_SIZE; i++) { l[i] = 1.0f; r[i] = 1.0f; }
            fx_v16_process_slicer(9, l, r, &b);
            uint32_t cur_ph = g_v16->slicer[9].phase_u32;
            if (cur_ph < prev_ph) {
                int smp = (blk + 1) * DSP_BLOCK_SIZE;
                double bars = (double)smp / bar_smp;
                double err_smp = fabs(bars - floor(bars + 0.5)) * bar_smp;
                double err_ms = err_smp * 1000.0 / sr;
                if (err_ms > max_err_ms) max_err_ms = err_ms;
                wraps++;
            }
            prev_ph = cur_ph;
        }
        CHECK(wraps > 20 && max_err_ms < 3.0, "unlocked synced slicer stays within 3 ms over 2 minutes");
    }
}

int main(void) {
    test_fx_reset_host();
    fx_v16_init();
    test_inc_accuracy();
    test_trem_sync_2min();
    test_trem_peak_on_beat_one();
    test_non_trem_no_phase_jump();
    test_slicer_beat_one();
    test_slicer_unlocked_sync_2min();
    if (g_fails == 0) {
        printf("PASS: test_beat_clock DSP_BLOCK_SIZE=%d (%d checks)\n", DSP_BLOCK_SIZE, g_checks);
        return 0;
    }
    fprintf(stderr, "FAIL: test_beat_clock (%d/%d failed)\n", g_fails, g_checks);
    return 1;
}
