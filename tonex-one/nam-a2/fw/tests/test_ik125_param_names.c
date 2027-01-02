/* Host unit tests for TONEX Pedal 4-char short effect parameter names & 8-char OLED formatting
 * (fw/ik125_param_names.h, Issue #192). Built & run via: sh fw/tests/run_host_tests.sh */
#include <stdio.h>
#include <string.h>

#include "../ik125_param_names.h"

static int g_failed = 0;
#define CHECK(cond) do { \
    if (!(cond)) { \
        printf("  FAIL %s:%d: %s\n", __FILE__, __LINE__, #cond); \
        g_failed = 1; \
    } \
} while (0)

static void expect_set(uint8_t blk, uint8_t raw_model,
                       const char *w0, const char *w1, const char *w2, const char *w3) {
    const char *want[4] = { w0, w1, w2, w3 };
    for (uint8_t p = 0u; p < 4u; p++) {
        char got[5];
        memset(got, 'x', sizeof(got));
        ik125_param_label4_from(blk, raw_model, p, got);
        if (strcmp(got, want[p]) != 0) {
            printf("  FAIL blk=%u model=%u p=%u: got \"%s\", want \"%s\"\n",
                   (unsigned)blk, (unsigned)raw_model, (unsigned)p, got, want[p]);
            g_failed = 1;
        }
    }
}

static void expect_fmt(const char lbl4[4], int pct, const char *want) {
    char got[9];
    memset(got, 'x', sizeof(got));
    ik125_fmt_param_pct(got, lbl4, pct);
    if (strlen(got) != 8u || strcmp(got, want) != 0) {
        printf("  FAIL fmt(\"%.4s\", %d): got \"%s\" (len %zu), want \"%s\"\n",
               lbl4, pct, got, strlen(got), want);
        g_failed = 1;
    }
}

static void test_table_invariants(void) {
    for (unsigned w = 0u; w < IK125_PWORD_COUNT; w++) {
        for (unsigned c = 0u; c < 4u; c++) {
            char ch = k_ik125_pword[w][c];
            int ok = (ch >= 'A' && ch <= 'Z') || (ch >= '0' && ch <= '9') || ch == ' ' || ch == '-';
            CHECK(ok);
        }
    }
    for (unsigned s = 0u; s < IK125_PSET_COUNT; s++) {
        for (unsigned p = 0u; p < 4u; p++) {
            CHECK(k_ik125_pset[s][p] < IK125_PWORD_COUNT);
        }
    }
    for (unsigned cat = 0u; cat < 15u; cat++) {
        for (unsigned sub = 0u; sub < 8u; sub++) {
            CHECK(k_ik125_fx_pset[cat][sub] < IK125_PSET_COUNT);
        }
    }
}

static void test_nam_amp_cab(void) {
    /* NAM capture (model 0) vs Built-in Amp (model 1..16) on both NAM1 and NAM2 */
    expect_set(FX_NAM1, 0u, "IN  ", "OUT ", "MIX ", "ALGN");
    expect_set(FX_NAM2, 0u, "IN  ", "OUT ", "MIX ", "ALGN");
    for (uint8_t m = 1u; m <= 16u; m++) {
        expect_set(FX_NAM1, m, "GAIN", "MSTR", "PRES", "LVL ");
        expect_set(FX_NAM2, m, "GAIN", "MSTR", "PRES", "LVL ");
    }
    /* Custom IR (0) and all built-in cabs (1..16) on both CAB1 and CAB2 */
    for (uint8_t m = 0u; m <= 16u; m++) {
        expect_set(FX_CAB1, m, "LCUT", "HCUT", "LVL ", "ALGN");
        expect_set(FX_CAB2, m, "LCUT", "HCUT", "LVL ", "ALGN");
    }
}

static void test_all_categories_and_special_models(void) {
    /* Gate: Classic (0), Hard (1), Expander (2), Soft Gate (4), invalid gate sub 3 -> Classic */
    expect_set(FX_GATE, 0u, "THRS", "REL ", "HOLD", "FLOR");
    expect_set(FX_GATE, 1u, "THRS", "REL ", "HOLD", "--- ");
    expect_set(FX_GATE, 2u, "THRS", "RATO", "KNEE", "REL ");
    expect_set(FX_GATE, FXGATE_SOFT, "THRS", "DCAY", "SOFT", "FLOR");
    expect_set(FX_DRIVE, (uint8_t)((FXCAT_GATE << 3) | FXGATE_SOFT), "THRS", "DCAY", "SOFT", "FLOR");
    expect_set(FX_GATE, 3u, "THRS", "REL ", "HOLD", "FLOR"); /* legacy gate sub 3 falls back to Classic */

    /* Twin Echo (FX_MODEL_TWIN_ECHO = 11) in Delay, Gate, and any assignable slot */
    expect_set(FX_DELAY, FX_MODEL_TWIN_ECHO, "TIME", "FDBK", "MIX ", "MOD ");
    expect_set(FX_GATE,  FX_MODEL_TWIN_ECHO, "TIME", "FDBK", "MIX ", "MOD ");
    expect_set(FX_DRIVE, FX_MODEL_TWIN_ECHO, "TIME", "FDBK", "MIX ", "MOD ");

    /* Compressor (all 8) */
    expect_set(FX_COMP, 0u, "COMP", "SPD ", "BLND", "LVL ");
    expect_set(FX_COMP, 1u, "THRS", "RATO", "ATK ", "LVL ");
    expect_set(FX_COMP, 2u, "SENS", "ATK ", "TONE", "LVL ");
    expect_set(FX_COMP, 3u, "SUST", "ATK ", "TONE", "LVL ");
    expect_set(FX_COMP, 4u, "SUST", "BLND", "TONE", "LVL ");
    expect_set(FX_COMP, 5u, "SUST", "ATK ", "TONE", "LVL ");
    expect_set(FX_COMP, 6u, "IN  ", "RATO", "REL ", "LVL ");
    expect_set(FX_COMP, 7u, "SQUZ", "TONE", "BLND", "LVL ");

    /* Drive (0..6) + unmapped sub 7 fallback */
    for (uint8_t s = 0u; s < 7u; s++) {
        expect_set(FX_DRIVE, s, "DRIV", "TONE", "LVL ", "BLND");
    }
    expect_set(FX_DRIVE, 7u, "P1  ", "P2  ", "P3  ", "P4  ");

    /* EQ: tone stacks (0..3) vs multi-band (4..7) */
    for (uint8_t s = 0u; s < 4u; s++) {
        expect_set(FX_EQ, s, "BASS", "MID ", "TREB", "PRES");
    }
    for (uint8_t s = 4u; s < 8u; s++) {
        expect_set(FX_EQ, s, "P1  ", "P2  ", "P3  ", "P4  ");
    }

    /* Filter + RingMod (default slot and reassigned slot) */
    expect_set(FX_FILTER, 0u, "SENS", "RESO", "RANG", "MIX ");
    expect_set(FX_FILTER, 1u, "SENS", "RESO", "RANG", "MIX ");
    expect_set(FX_FILTER, 2u, "PEDL", "RESO", "RANG", "MIX ");
    expect_set(FX_FILTER, 3u, "SENS", "RESO", "RANG", "MIX ");
    expect_set(FX_FILTER, 4u, "RATE", "RESO", "RANG", "MIX ");
    expect_set(FX_FILTER, FXFLT_RINGMOD, "FREQ", "--- ", "LVL ", "MIX ");
    expect_set(FX_MOD, (uint8_t)((FXCAT_FILTER << 3) | FXFLT_RINGMOD), "FREQ", "--- ", "LVL ", "MIX ");

    /* Mod 1 (0..7) */
    expect_set(FX_MOD, 0u, "RATE", "DPTH", "MIX ", "FDBK");
    expect_set(FX_MOD, 1u, "RATE", "DPTH", "MIX ", "--- ");
    expect_set(FX_MOD, 2u, "RATE", "DPTH", "MIX ", "FDBK");
    expect_set(FX_MOD, 3u, "RATE", "DPTH", "MIX ", "FDBK");
    expect_set(FX_MOD, 4u, "RATE", "DPTH", "MIX ", "--- ");
    expect_set(FX_MOD, 5u, "WDTH", "DPTH", "LCUT", "HCUT");
    expect_set(FX_MOD, 6u, "WDTH", "PHAS", "DLY ", "DIR ");
    expect_set(FX_MOD, 7u, "WDTH", "--- ", "--- ", "--- ");

    /* Mod 2 (0..6) */
    expect_set(FX_MOD2, 0u, "RATE", "DPTH", "MIX ", "FDBK");
    expect_set(FX_MOD2, 1u, "RATE", "DPTH", "MIX ", "FDBK");
    expect_set(FX_MOD2, 2u, "RATE", "DPTH", "MIX ", "FDBK");
    expect_set(FX_MOD2, 3u, "RATE", "DPTH", "MIX ", "SPRD");
    expect_set(FX_MOD2, 4u, "RATE", "DPTH", "MIX ", "SPRD");
    expect_set(FX_MOD2, 5u, "SPD ", "DPTH", "MIX ", "--- ");
    expect_set(FX_MOD2, 6u, "RATE", "DPTH", "MIX ", "PAT ");

    /* Pitch (0..7) */
    expect_set(FX_PITCH, 0u, "OCT ", "DRY ", "TONE", "WIND");
    expect_set(FX_PITCH, 1u, "OCT ", "DRY ", "TONE", "WIND");
    expect_set(FX_PITCH, 2u, "SUB ", "UP  ", "DRY ", "TONE");
    expect_set(FX_PITCH, 3u, "DTUN", "MIX ", "WIND", "TONE");
    expect_set(FX_PITCH, 4u, "PTCH", "MIX ", "TONE", "WIND");
    expect_set(FX_PITCH, 5u, "DROP", "WIND", "TONE", "MIX ");
    expect_set(FX_PITCH, 6u, "KEY ", "SCAL", "INTV", "MIX ");
    expect_set(FX_PITCH, 7u, "INTV", "RISE", "FALL", "MIX ");

    /* Delay (0..7) */
    expect_set(FX_DELAY, 0u, "TIME", "FDBK", "MIX ", "TONE");
    expect_set(FX_DELAY, 1u, "TIME", "FDBK", "MIX ", "TONE");
    expect_set(FX_DELAY, 2u, "TIME", "FDBK", "MIX ", "TONE");
    expect_set(FX_DELAY, 3u, "TIME", "FDBK", "MIX ", "TONE");
    expect_set(FX_DELAY, 4u, "TIME", "FDBK", "MIX ", "MOD ");
    expect_set(FX_DELAY, 5u, "TIME", "FDBK", "MIX ", "TONE");
    expect_set(FX_DELAY, 6u, "TIME", "FDBK", "MIX ", "MOD ");
    expect_set(FX_DELAY, 7u, "TIME", "FDBK", "MIX ", "TONE");

    /* Reverb (0..7) */
    expect_set(FX_REVERB, 0u, "DCAY", "DAMP", "MIX ", "WDTH");
    expect_set(FX_REVERB, 1u, "DCAY", "DAMP", "MIX ", "WDTH");
    expect_set(FX_REVERB, 2u, "DCAY", "DAMP", "MIX ", "WDTH");
    expect_set(FX_REVERB, 3u, "DCAY", "DAMP", "MIX ", "WDTH");
    expect_set(FX_REVERB, 4u, "DCAY", "DAMP", "MIX ", "SHIM");
    expect_set(FX_REVERB, 5u, "DCAY", "DAMP", "MIX ", "WDTH");
    expect_set(FX_REVERB, 6u, "DCAY", "DAMP", "MIX ", "WDTH");
    expect_set(FX_REVERB, 7u, "DCAY", "DAMP", "MIX ", "SHIM");

    /* Acoustic (FXCAT_ACOUSTIC = 11, subs 0..5) */
    for (uint8_t s = 0u; s < 4u; s++) {
        expect_set(FX_DRIVE, (uint8_t)((FXCAT_ACOUSTIC << 3) | s), "BODY", "TONE", "PIEZ", "LVL ");
    }
    expect_set(FX_DRIVE, (uint8_t)((FXCAT_ACOUSTIC << 3) | 4u), "BODY", "TONE", "12ST", "LVL ");
    expect_set(FX_DRIVE, (uint8_t)((FXCAT_ACOUSTIC << 3) | 5u), "BODY", "TONE", "12ST", "LVL ");

    /* Freeze (FXCAT_FREEZE = 12, subs 0..3) */
    expect_set(FX_MOD, (uint8_t)((FXCAT_FREEZE << 3) | 0u), "PAD ", "RISE", "FALL", "TONE");
    expect_set(FX_MOD, (uint8_t)((FXCAT_FREEZE << 3) | 1u), "PAD ", "RISE", "FALL", "TONE");
    expect_set(FX_MOD, (uint8_t)((FXCAT_FREEZE << 3) | 2u), "SENS", "ATK ", "TONE", "MIX ");
    expect_set(FX_MOD, (uint8_t)((FXCAT_FREEZE << 3) | 3u), "LEN ", "PTCH", "SCRB", "MIX ");

    /* Drive 2 (FXCAT_DRIVE2 = 13, subs 0..5) */
    expect_set(FX_DRIVE, (uint8_t)((FXCAT_DRIVE2 << 3) | 0u), "GAIN", "TREB", "VOL ", "BASS");
    expect_set(FX_DRIVE, (uint8_t)((FXCAT_DRIVE2 << 3) | 1u), "FUZZ", "BIAS", "VOL ", "IN  ");
    expect_set(FX_DRIVE, (uint8_t)((FXCAT_DRIVE2 << 3) | 2u), "FUZZ", "BIAS", "VOL ", "IN  ");
    expect_set(FX_DRIVE, (uint8_t)((FXCAT_DRIVE2 << 3) | 3u), "BITS", "RATE", "MIX ", "FILT");
    expect_set(FX_DRIVE, (uint8_t)((FXCAT_DRIVE2 << 3) | 4u), "DRIV", "WOW ", "TONE", "MIX ");
    expect_set(FX_DRIVE, (uint8_t)((FXCAT_DRIVE2 << 3) | 5u), "TRIG", "SAG ", "RCOV", "MIX ");

    /* Feedback (FXCAT_FEEDBACK = 14, subs 0..7) */
    for (uint8_t s = 0u; s < 8u; s++) {
        expect_set(FX_PITCH, (uint8_t)((FXCAT_FEEDBACK << 3) | s), "LVL ", "ONST", "SENS", "DRFT");
    }

    /* Extended FX (FXCAT_EXT = 15, subs 0..7) */
    expect_set(FX_EQ, (uint8_t)((FXCAT_EXT << 3) | 0u), "AMT ", "LVL ", "THRS", "--- ");
    expect_set(FX_EQ, (uint8_t)((FXCAT_EXT << 3) | 1u), "DCAY", "BRIT", "DTUN", "MIX ");
    expect_set(FX_EQ, (uint8_t)((FXCAT_EXT << 3) | 2u), "REGN", "TONE", "AIR ", "MIX ");
    expect_set(FX_EQ, (uint8_t)((FXCAT_EXT << 3) | 3u), "TIME", "FDBK", "GLCH", "MIX ");
    expect_set(FX_EQ, (uint8_t)((FXCAT_EXT << 3) | 4u), "DCAY", "WARP", "CRSH", "MIX ");
    expect_set(FX_EQ, (uint8_t)((FXCAT_EXT << 3) | 5u), "DCAY", "ROOT", "DAMP", "MIX ");
    expect_set(FX_EQ, (uint8_t)((FXCAT_EXT << 3) | 6u), "FDBK", "TIME", "DRIV", "MIX ");
    expect_set(FX_EQ, (uint8_t)((FXCAT_EXT << 3) | 7u), "SPRD", "DBLV", "DET ", "--- ");

    /* Out-of-bounds block falls back safely to P1..P4 */
    expect_set(FX_NUM_BLOCKS, 0u, "P1  ", "P2  ", "P3  ", "P4  ");
    expect_set(255u, 127u, "P1  ", "P2  ", "P3  ", "P4  ");
}

static void test_8char_formatting(void) {
    /* Edge percentages: 0, 9, 10, 42, 54, 99, 100 and clamping */
    expect_fmt("DRIV",   0, "DRIV   0");
    expect_fmt("DRIV",   9, "DRIV   9");
    expect_fmt("DRIV",  10, "DRIV  10");
    expect_fmt("DRIV",  42, "DRIV  42");
    expect_fmt("DRIV",  99, "DRIV  99");
    expect_fmt("DRIV", 100, "DRIV 100");
    expect_fmt("FDBK",  54, "FDBK  54");
    expect_fmt("MIX ",   0, "MIX    0");
    expect_fmt("MIX ",   9, "MIX    9");
    expect_fmt("MIX ",  10, "MIX   10");
    expect_fmt("MIX ",  99, "MIX   99");
    expect_fmt("MIX ", 100, "MIX  100");
    expect_fmt("DRIV",  -5, "DRIV   0");
    expect_fmt("DRIV", 150, "DRIV 100");

    /* Sweep every percentage 0..100: always exact 8 chars with space separator at index 4 */
    for (int pct = 0; pct <= 100; pct++) {
        char buf[9];
        ik125_fmt_param_pct(buf, "THRS", pct);
        CHECK(strlen(buf) == 8u);
        CHECK(buf[4] == ' ');
    }
}

int main(void) {
    test_table_invariants();
    test_nam_amp_cab();
    test_all_categories_and_special_models();
    test_8char_formatting();
    if (g_failed) return 1;
    printf("test_ik125_param_names: ALL PASSED\n");
    return 0;
}
