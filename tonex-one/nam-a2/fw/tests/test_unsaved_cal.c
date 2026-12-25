/* Host unit tests for unsaved_cal.h: which levels an unsaved capture plays at when its preset comes back. */
#include <stdio.h>
#include <string.h>

#include "../unsaved_cal.h"

static int g_failed;
#define CHECK(cond) do { if (!(cond)) { printf("  FAIL %s:%d  %s\n", __FILE__, __LINE__, #cond); g_failed = 1; } } while (0)

static nam_cal_cfg_t g_of[DSP_NUM_SLOTS];
static uint32_t g_draft[DSP_SLOT_MASK_WORDS];
static const unsaved_cal_t U = { g_of, g_draft };

static nam_cal_cfg_t level(int db10) {
    nam_cal_cfg_t c = { NAM_CAL_MAGIC, 0u, { 0, 0 }, { (int16_t)db10, 0 } };
    return c;
}

/* As main.c and dsp.c do it */
static void edit(int slot) {
    if (!((g_draft[slot >> 5] >> (slot & 31)) & 1u)) unsaved_cal_drop(&U, slot);
    g_draft[slot >> 5] |= 1u << (slot & 31);
}
static void saved(int slot) { g_draft[slot >> 5] &= ~(1u << (slot & 31)); }
static void load(int slot, int live_db10, int db10) {
    nam_cal_cfg_t was = level(live_db10), is = level(db10);
    edit(slot);
    unsaved_cal_begin(&U, slot, &was);
    unsaved_cal_follow(&U, slot, &is);
}

int main(void) {
    const int slots[] = { 0, 31, 32, DSP_NUM_SLOTS - 1 };
    for (int i = 0; i < 4; i++) {
        const int s = slots[i];
        const nam_cal_cfg_t turned = level(-50);
        CHECK(!unsaved_cal_get(&U, s));

        load(s, 2, -72);
        CHECK(unsaved_cal_get(&U, s) && unsaved_cal_get(&U, s)->out_db10[0] == -72);
        unsaved_cal_follow(&U, s, &turned); /* its level changed by hand */
        CHECK(unsaved_cal_get(&U, s)->out_db10[0] == -50);
        for (int k = 0; k < DSP_NUM_SLOTS; k++) CHECK(k == s || !unsaved_cal_get(&U, k));

        saved(s); /* Save or Reset: the slot's own level is right again */
        CHECK(!unsaved_cal_get(&U, s));
        edit(s); /* a knob, no capture */
        unsaved_cal_follow(&U, s, &turned);
        CHECK(!unsaved_cal_get(&U, s));
        load(s, 2, -72);
        edit(s); /* the app marks it again each time it's back */
        CHECK(unsaved_cal_get(&U, s) && unsaved_cal_get(&U, s)->out_db10[0] == -72);
        saved(s);
    }

    /* Without memory for them, and before the draft bits are set up: the saved levels, no crash. */
    const nam_cal_cfg_t c = level(1);
    const unsaved_cal_t none = { 0, g_draft }, early = { g_of, 0 };
    unsaved_cal_begin(&none, 3, &c);
    unsaved_cal_follow(&none, 3, &c);
    unsaved_cal_drop(&none, 3);
    CHECK(!unsaved_cal_get(&none, 3) && !unsaved_cal_get(&early, 3));

    printf("%s\n", g_failed ? "test_unsaved_cal: FAILED" : "test_unsaved_cal: ok");
    return g_failed;
}
