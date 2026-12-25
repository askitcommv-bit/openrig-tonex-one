/* Host integration tests combining real fw/freeze.c, fw/feedback.c, fw/tuner.c, and fw/midi_map.h.
 * Covers Momentary/Latch triggers, PC/MMC discrete pulses, Feedbacker Hold across enabled/disabled/
 * unavailable Freeze memory, preset reset while held, and rapid transitions without stuck triggers.
 * Built & run via: sh fw/tests/run_host_tests.sh */
#include <math.h>
#include <stdio.h>
#include <stdint.h>
#include <string.h>

static uint8_t g_fake_sdram[1024 * 1024];
static size_t  g_fake_sdram_off = 0;
static int     g_sdram_ok_flag = 0;

int sdram_ok(void) { return g_sdram_ok_flag; }
void *sdram_alloc(size_t bytes) {
    if (!g_sdram_ok_flag) return NULL;
    size_t aligned = (bytes + 31u) & ~(size_t)31u;
    if (g_fake_sdram_off + aligned > sizeof(g_fake_sdram)) return NULL;
    void *p = &g_fake_sdram[g_fake_sdram_off];
    g_fake_sdram_off += aligned;
    return p;
}

int g_ext_itcm = 1;
#define FRZ_SD(n) ((void)(n))

#define g_ring tuner_g_ring
#include "../tuner.c"
#undef g_ring
#include "../freeze.c"
#include "../feedback.c"
#include "../midi_map.h"
#include "still.h"

static int g_failed = 0;
#define CHECK(cond) do { \
    if (!(cond)) { \
        printf("  FAIL %s:%d  %s\n", __FILE__, __LINE__, #cond); \
        g_failed = 1; \
    } \
} while (0)

#define PI2 6.283185307179586

static void run_midi_action(const midi_map_entry_t *e, uint8_t val, int pressed,
                            uint8_t origin, void *ctx) {
    (void)val;
    (void)origin;
    (void)ctx;
    if (e->action == MM_ACT_FREEZE_TRIGGER) {
        (void)midi_map_apply_freeze_trigger(e->msg_type, pressed, freeze_set_trigger);
    }
}

static void feed_audio(int blocks, double hz, float amp,
                       const fx_block_t *frz_blk, int run_frz,
                       const fx_block_t *fb_blk, int fb_on,
                       float *out_frz_rms, float *out_fb_rms) {
    static uint32_t samp = 0;
    double frz_sq = 0.0;
    double fb_sq = 0.0;
    for (int b = 0; b < blocks; b++) {
        float l[48], r[48];
        for (int i = 0; i < 48; i++) {
            float x = 0.0f;
            if (amp > 0.0f) {
                double ph = PI2 * hz * ((double)samp / 48000.0);
                x = (float)(amp * (sin(ph) + 0.4 * sin(2.0 * ph) + 0.2 * sin(3.0 * ph)));
            }
            l[i] = x;
            r[i] = x;
            samp++;
        }
        tuner_process_48(l);

        if (run_frz && frz_blk) {
            float fl[48], fr[48];
            memcpy(fl, l, sizeof(fl));
            memcpy(fr, r, sizeof(fr));
            freeze_process(fl, fr, still(frz_blk), 32u);
            for (int i = 0; i < 48; i++) {
                float dl = fl[i] - l[i];
                float dr = fr[i] - r[i];
                frz_sq += 0.5 * ((double)dl * dl + (double)dr * dr);
            }
        }
        if (fb_blk) {
            float bl[48], br[48];
            memcpy(bl, l, sizeof(bl));
            memcpy(br, r, sizeof(br));
            feedback_process(0, bl, br, still(fb_blk), fb_on);
            for (int i = 0; i < 48; i++) {
                float d = bl[i] - l[i];
                fb_sq += (double)d * d;
            }
        }
    }
    if (out_frz_rms) {
        *out_frz_rms = (float)sqrt(frz_sq / (double)(blocks * 48));
    }
    if (out_fb_rms) {
        *out_fb_rms = (float)sqrt(fb_sq / (double)(blocks * 48));
    }
}

static fx_block_t make_frz_blk(uint8_t sub_model) {
    fx_block_t b = { 1u, (uint8_t)((FXCAT_FREEZE << 3) | (sub_model & 7u)), { 100u, 10u, 20u, 100u } };
    return b;
}

static fx_block_t make_fb_blk(uint8_t sub_model) {
    fx_block_t b = { 1u, (uint8_t)((FXCAT_FEEDBACK << 3) | (sub_model & 7u)), { 110u, 10u, 100u, 20u } };
    return b;
}

static void test_feedback_hold_without_freeze_sdram(const midi_map_entry_t *map, uint8_t n_map,
                                                    midi_press_t *presses) {
    /* Before SDRAM init, Freeze memory is unavailable; Feedbacker Hold must still respond. */
    g_sdram_ok_flag = 0;
    tuner_init();
    freeze_init();
    feedback_reset_slot(0);

    fx_block_t frz = make_frz_blk(0u);
    fx_block_t fb  = make_fb_blk(FEEDBACK_SUB_HOLD | 1u);
    float frz_rms = 0.0f, fb_rms = 0.0f;

    /* Feed steady note without trigger held: Freeze stays inactive, Feedbacker silent. */
    feed_audio(250, 220.0, 0.25f, &frz, 1, &fb, 1, &frz_rms, &fb_rms);
    CHECK(frz_rms == 0.0f);
    CHECK(!freeze_is_active());
    CHECK(!freeze_trigger_held());
    CHECK(!feedback_ringing(0));

    /* Press CC trigger -> Feedbacker blooms in Hold mode even with no Freeze SDRAM. */
    midi_map_msg_t cc_down = { MM_TYPE_CC, 0u, 33u, 127u, 1u };
    midi_map_dispatch(map, n_map, presses, &cc_down, 10u, 0u, run_midi_action, NULL);
    CHECK(freeze_trigger_held() == 1);
    feed_audio(350, 220.0, 0.20f, &frz, 1, &fb, 1, &frz_rms, &fb_rms);
    CHECK(frz_rms == 0.0f);
    CHECK(feedback_ringing(0) != 0);
    CHECK(fb_rms > 0.01f);

    /* Release CC trigger -> Feedbacker releases and fades out. */
    midi_map_msg_t cc_up = { MM_TYPE_CC, 0u, 33u, 0u, 0u };
    midi_map_dispatch(map, n_map, presses, &cc_up, 20u, 0u, run_midi_action, NULL);
    CHECK(freeze_trigger_held() == 0);
    feed_audio(500, 220.0, 0.0f, &frz, 1, &fb, 1, NULL, &fb_rms);
    CHECK(!feedback_ringing(0));
}

static void test_momentary_and_feedback_states(const midi_map_entry_t *map, uint8_t n_map,
                                               midi_press_t *presses) {
    g_sdram_ok_flag = 1;
    tuner_init();
    freeze_init();
    feedback_reset_slot(0);

    fx_block_t frz_mom = make_frz_blk(1u);
    fx_block_t fb_hold = make_fb_blk(FEEDBACK_SUB_HOLD | 1u);
    float frz_rms = 0.0f, fb_rms = 0.0f;

    /* Fill capture ring with chord before freezing */
    feed_audio(450, 196.0, 0.25f, &frz_mom, 1, &fb_hold, 0, NULL, NULL);

    /* CC press -> Momentary Freeze + Feedbacker Hold (disabled fb_on=0 first) */
    midi_map_msg_t cc_down = { MM_TYPE_CC, 0u, 33u, 127u, 1u };
    midi_map_dispatch(map, n_map, presses, &cc_down, 30u, 0u, run_midi_action, NULL);
    CHECK(freeze_trigger_held() == 1);

    /* With Freeze active and Feedbacker disabled (on=0), Freeze plays and Feedbacker stays off */
    feed_audio(200, 196.0, 0.0f, &frz_mom, 1, &fb_hold, 0, &frz_rms, &fb_rms);
    CHECK(freeze_is_active() == 1);
    CHECK(frz_rms > 0.005f);
    CHECK(fb_rms == 0.0f);
    CHECK(!feedback_ringing(0));

    /* Enable Feedbacker while trigger is still held and pitch is present */
    feed_audio(350, 196.0, 0.20f, &frz_mom, 1, &fb_hold, 1, &frz_rms, &fb_rms);
    CHECK(freeze_is_active() == 1);
    CHECK(feedback_ringing(0) != 0);
    CHECK(fb_rms > 0.01f);

    /* CC release -> Momentary Freeze and Feedbacker Hold both release and fade out */
    midi_map_msg_t cc_up = { MM_TYPE_CC, 0u, 33u, 0u, 0u };
    midi_map_dispatch(map, n_map, presses, &cc_up, 40u, 0u, run_midi_action, NULL);
    CHECK(freeze_trigger_held() == 0);
    feed_audio(600, 196.0, 0.0f, &frz_mom, 1, &fb_hold, 1, &frz_rms, &fb_rms);
    CHECK(freeze_is_active() == 0);
    CHECK(!feedback_ringing(0));
    feed_audio(100, 196.0, 0.0f, &frz_mom, 1, &fb_hold, 1, &frz_rms, &fb_rms);
    CHECK(frz_rms < 1e-4f);
    CHECK(fb_rms < 1e-4f);
}

static void test_latch_pc_mmc_and_reset_while_held(const midi_map_entry_t *map, uint8_t n_map,
                                                   midi_press_t *presses) {
    fx_block_t frz_latch = make_frz_blk(0u);
    fx_block_t fb_hold   = make_fb_blk(FEEDBACK_SUB_HOLD | 0u);
    float frz_rms = 0.0f, fb_rms = 0.0f;

    freeze_reset();
    feedback_reset_slot(0);
    feed_audio(450, 246.94, 0.25f, &frz_latch, 1, &fb_hold, 1, NULL, NULL);

    /* PC discrete pulse #1 -> Latch ON, trigger NEVER stuck held */
    midi_map_msg_t pc1 = { MM_TYPE_PC, 0u, 5u, 127u, 1u };
    midi_map_dispatch(map, n_map, presses, &pc1, 50u, 0u, run_midi_action, NULL);
    CHECK(freeze_trigger_held() == 0);
    feed_audio(120, 246.94, 0.0f, &frz_latch, 1, &fb_hold, 1, &frz_rms, &fb_rms);
    CHECK(freeze_is_active() == 1);
    CHECK(frz_rms > 0.005f);
    CHECK(!feedback_ringing(0)); /* PC is a pulse, not held, so Feedbacker Hold stays quiet */

    /* PC discrete pulse #2 -> Latch OFF */
    midi_map_dispatch(map, n_map, presses, &pc1, 60u, 0u, run_midi_action, NULL);
    CHECK(freeze_trigger_held() == 0);
    feed_audio(10, 246.94, 0.0f, &frz_latch, 1, &fb_hold, 1, NULL, NULL);
    CHECK(freeze_is_active() == 0);

    /* MMC discrete pulses -> toggle Latch ON, OFF, ON cleanly */
    midi_map_msg_t mmc1 = { MM_TYPE_MMC, 0u, 6u, 127u, 1u };
    feed_audio(350, 246.94, 0.25f, &frz_latch, 1, &fb_hold, 1, NULL, NULL);
    midi_map_dispatch(map, n_map, presses, &mmc1, 70u, 0u, run_midi_action, NULL);
    CHECK(freeze_trigger_held() == 0);
    feed_audio(10, 246.94, 0.0f, &frz_latch, 1, &fb_hold, 1, NULL, NULL);
    CHECK(freeze_is_active() == 1);

    midi_map_dispatch(map, n_map, presses, &mmc1, 80u, 0u, run_midi_action, NULL);
    CHECK(freeze_trigger_held() == 0);
    feed_audio(10, 246.94, 0.0f, &frz_latch, 1, &fb_hold, 1, NULL, NULL);
    CHECK(freeze_is_active() == 0);

    /* Hold CC trigger, activate Freeze + Feedbacker, then reset mid-hold (preset switch) */
    midi_map_msg_t cc_down = { MM_TYPE_CC, 0u, 33u, 127u, 1u };
    midi_map_dispatch(map, n_map, presses, &cc_down, 90u, 0u, run_midi_action, NULL);
    CHECK(freeze_trigger_held() == 1);
    feed_audio(350, 246.94, 0.25f, &frz_latch, 1, &fb_hold, 1, &frz_rms, &fb_rms);
    CHECK(freeze_is_active() == 1);
    CHECK(feedback_ringing(0) != 0);

    /* Preset switch resets both engines cleanly */
    freeze_reset();
    feedback_reset_slot(0);
    CHECK(freeze_trigger_held() == 0);
    CHECK(freeze_is_active() == 0);
    CHECK(!feedback_ringing(0));

    /* Subsequent PC + CC transitions work cleanly with no stuck trigger */
    feed_audio(400, 246.94, 0.25f, &frz_latch, 1, &fb_hold, 1, NULL, NULL);
    midi_map_dispatch(map, n_map, presses, &pc1, 100u, 0u, run_midi_action, NULL);
    CHECK(freeze_trigger_held() == 0);
    feed_audio(5, 246.94, 0.0f, &frz_latch, 1, &fb_hold, 1, NULL, NULL);
    CHECK(freeze_is_active() == 1);

    /* Repeated alternating transitions across Momentary and Latch */
    fx_block_t frz_mom = make_frz_blk(1u);
    midi_map_msg_t cc_up = { MM_TYPE_CC, 0u, 33u, 0u, 0u };
    for (uint32_t k = 0; k < 10u; k++) {
        uint32_t tick = 200u + k * 20u;
        midi_map_dispatch(map, n_map, presses, &cc_down, tick, 0u, run_midi_action, NULL);
        CHECK(freeze_trigger_held() == 1);
        feed_audio(4, 246.94, 0.1f, &frz_mom, 1, &fb_hold, 1, NULL, NULL);
        CHECK(freeze_is_active() == 1);

        midi_map_dispatch(map, n_map, presses, &cc_up, tick + 5u, 0u, run_midi_action, NULL);
        CHECK(freeze_trigger_held() == 0);
        feed_audio(4, 246.94, 0.1f, &frz_mom, 1, &fb_hold, 1, NULL, NULL);
        CHECK(freeze_is_active() == 0);

        midi_map_dispatch(map, n_map, presses, &pc1, tick + 10u, 0u, run_midi_action, NULL);
        CHECK(freeze_trigger_held() == 0);
        feed_audio(4, 246.94, 0.1f, &frz_latch, 1, &fb_hold, 1, NULL, NULL);
        CHECK(freeze_is_active() == 1);

        midi_map_dispatch(map, n_map, presses, &mmc1, tick + 15u, 0u, run_midi_action, NULL);
        CHECK(freeze_trigger_held() == 0);
        feed_audio(4, 246.94, 0.1f, &frz_latch, 1, &fb_hold, 1, NULL, NULL);
        CHECK(freeze_is_active() == 0);
    }
}

int main(void) {
    const midi_map_entry_t map[3] = {
        { MM_TYPE_CC,  0u, 33u, MM_ACT_FREEZE_TRIGGER, 0u, 0u },
        { MM_TYPE_PC,  0u,  5u, MM_ACT_FREEZE_TRIGGER, 0u, 0u },
        { MM_TYPE_MMC, MM_CHANNEL_ANY, 6u, MM_ACT_FREEZE_TRIGGER, 0u, 0u },
    };
    midi_press_t presses[MIDI_PRESS_MAX];
    memset(presses, 0, sizeof(presses));

    test_feedback_hold_without_freeze_sdram(map, 3u, presses);
    test_momentary_and_feedback_states(map, 3u, presses);
    test_latch_pc_mmc_and_reset_while_held(map, 3u, presses);

    if (g_failed) return 1;
    printf("test_freeze_feedback: OK\n");
    return 0;
}
