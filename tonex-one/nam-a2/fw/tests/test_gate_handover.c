/* Host unit tests for the gate hand-over on a preset switch (fw/fx.c, used by dsp.c's commit),
 * built with the host gcc:
 *   sh fw/tests/run_host_tests.sh
 * GitHub #24: a switch reset every effect, so the gate reopened and was heard closing on the noise
 * again. The outgoing preset's first gate now hands its state to the incoming preset's first gate.
 * fx.c is included directly so a slot's state can be reset the way a switch does. */
#include <math.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#include "../fx.c"
#include "../fx_plate.c" /* fx.c's ITCM section reaches the Studio Plate / Cloud tank */
#include "../fx_spring.c"
#include "../fx_twin.c"
#include "still.h"
int cold_code_ready(void) { return 0; } /* no cold image on the PC: fx.c leaves fx_v16 alone */

int g_ext_itcm = 0;     /* cold.h: the cold blob's ITCM part (no Studio Plate / Cloud here) */

/* ---- stubs (a switch's reset touches these; the gate never needs them) ------------------ */
int sdram_ok(void) { return 1; }
void *sdram_alloc(size_t n) { return calloc(1, n); }
void comp_reset(comp_state_t *st) { memset(st, 0, sizeof *st); }
void acoustic_reset_slot(int slot_idx) { (void)slot_idx; }
void feedback_reset_slot(int slot_idx) { (void)slot_idx; }
void dyneq_reset_slot(int slot_idx) { (void)slot_idx; }

/* ---- helpers -------------------------------------------------------------------------- */
static int g_failed;
#define CHECK(cond) do { if (!(cond)) { printf("  FAIL %s:%d  %s\n", __FILE__, __LINE__, #cond); g_failed = 1; } } while (0)

#define NOISE 0.004f /* hiss between notes: about -48 dBFS */

static fx_block_t gate(uint8_t model, uint8_t thresh) {
    fx_block_t b; memset(&b, 0, sizeof b);
    b.enabled = 1u; b.model = model;
    b.p[0] = thresh; b.p[1] = 40u; b.p[2] = 10u; b.p[3] = 0u;
    return b;
}

/* Runs `blocks` 1 ms blocks of hiss through the gate in `slot`; returns the loudest output sample
 * of the last block. */
static float hiss(int slot, const fx_block_t *b, int blocks) {
    static uint32_t seed = 1u;
    float worst = 0.0f;
    for (int k = 0; k < blocks; k++) {
        float l[48], r[48];
        for (int i = 0; i < 48; i++) {
            seed = seed * 1664525u + 1013904223u;
            float n = ((float)(seed >> 8) * (1.0f / 8388608.0f) - 1.0f) * NOISE;
            l[i] = n; r[i] = -n;
        }
        fx_process_gate(slot, l, r, still(b));
        if (k == blocks - 1)
            for (int i = 0; i < 48; i++) { float a = fabsf(l[i]); if (a > worst) worst = a; }
    }
    return worst;
}

static void order_default(uint8_t order[FX_NUM_BLOCKS]) {
    for (int i = 0; i < FX_NUM_BLOCKS; i++) order[i] = (uint8_t)i;
}

/* ---- tests ---------------------------------------------------------------------------- */

static void first_gate_follows_the_chain(void) {
    printf("the hand-over finds the first enabled gate along the chain\n");
    fx_block_t fx[FX_NUM_BLOCKS]; memset(fx, 0, sizeof fx);
    uint8_t order[FX_NUM_BLOCKS]; order_default(order);
    CHECK(fx_first_gate_slot(fx, order) == -1);          /* nothing enabled */
    fx[FX_GATE] = gate(0u, 40u);
    CHECK(fx_first_gate_slot(fx, order) == fx_slot_index(FX_GATE));
    fx[FX_GATE].enabled = 0u;
    CHECK(fx_first_gate_slot(fx, order) == -1);          /* a bypassed gate hands nothing over */
    fx[FX_GATE].enabled = 1u;
    /* the Drive slot turned into a gate, placed before the Gate block in the chain */
    fx[FX_DRIVE] = gate((uint8_t)(FXCAT_GATE << 3), 40u);
    order[0] = FX_DRIVE; order[FX_DRIVE] = 0u;
    CHECK(fx_first_gate_slot(fx, order) == fx_slot_index(FX_DRIVE));
    order[0] = 0xFFu;                                     /* empty chain positions are skipped */
    CHECK(fx_first_gate_slot(fx, order) == fx_slot_index(FX_GATE));
}

static void a_switch_without_hand_over_lets_the_hiss_through(void) {
    printf("without the hand-over a switch reopens the gate on the hiss (the #24 report)\n");
    fx_block_t b = gate(0u, 100u);                        /* threshold -33 dB, above the hiss */
    fx_reset_pre_time_state();
    CHECK(hiss(0, &b, 600) < NOISE * 0.05f);              /* closed on the hiss */
    fx_reset_pre_time_state();                            /* the switch */
    CHECK(hiss(0, &b, 1) > NOISE * 0.5f);                 /* open again: heard closing */
}

static void the_new_gate_carries_on_closed(void) {
    printf("with the hand-over the incoming gate stays closed through the switch, any model\n");
    for (uint8_t sub = 0u; sub < 3u; sub++) {
        fx_block_t b = gate(sub, 100u);
        fx_reset_pre_time_state();
        hiss(0, &b, 600);
        fx_gate_state_t g;
        fx_gate_save(0, &g);
        fx_reset_pre_time_state();
        fx_gate_restore(3, &g);                           /* the new preset's gate sits elsewhere */
        float first = hiss(3, &b, 1), later = hiss(3, &b, 200);
        printf("  model %u: first block after the switch %.6f, later %.6f\n", sub, first, later);
        CHECK(first < NOISE * 0.1f);
        CHECK(later < NOISE * 0.1f);
    }
}

static void a_note_after_the_switch_still_opens_it(void) {
    printf("a note played right after the switch opens the carried-over gate at once\n");
    fx_block_t b = gate(0u, 100u);
    fx_reset_pre_time_state();
    hiss(0, &b, 600);
    fx_gate_state_t g; fx_gate_save(0, &g);
    fx_reset_pre_time_state();
    fx_gate_restore(0, &g);
    float l[48], r[48];
    for (int k = 0; k < 3; k++) {
        for (int i = 0; i < 48; i++) { l[i] = 0.3f * sinf((float)(k * 48 + i) * 0.06f); r[i] = l[i]; }
        fx_process_gate(0, l, r, still(&b));
    }
    float pk = 0.0f;
    for (int i = 0; i < 48; i++) if (fabsf(l[i]) > pk) pk = fabsf(l[i]);
    CHECK(pk > 0.2f);                                     /* within 3 ms: the note is through */
}

int main(void) {
    first_gate_follows_the_chain();
    a_switch_without_hand_over_lets_the_hiss_through();
    the_new_gate_carries_on_closed();
    a_note_after_the_switch_still_opens_it();
    printf("test_gate_handover: %s\n", g_failed ? "FAILED" : "all passed");
    return g_failed;
}
