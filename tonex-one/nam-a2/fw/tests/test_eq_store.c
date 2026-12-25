/* Host unit tests for the per-block Multiband EQ store (fw/eq_store.c, fw/fx.c, v1.3.77, #92):
 *   sh fw/tests/run_host_tests.sh
 * Mirrors test_dyneq_store.c: live preset, saved slots, legacy presets, flash sectors (draft-safe),
 * wire round-trip, and independent per-slot biquad processing in fx_process_eq(). */
#include <math.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#include "../fx.c"
#include "../fx_plate.c"
#include "../fx_spring.c"
#include "../fx_twin.c"
#include "../eq_store.c"
#include "still.h"
int cold_code_ready(void) { return 0; } /* no cold image on the PC: fx.c leaves fx_v16 alone */

int g_ext_itcm = 0;
static int g_fail;
#define CHECK(cond) do { if (!(cond)) { printf("  FAIL %s:%d  %s\n", __FILE__, __LINE__, #cond); g_fail = 1; } } while (0)

static uint8_t g_flash[EQS_IMG_BYTES];
static int g_flash_writes;

int sdram_ok(void) { return 1; }
void *sdram_alloc(size_t bytes) { return calloc(1, bytes); }
void comp_reset(comp_state_t *st) { memset(st, 0, sizeof *st); }
void acoustic_reset_slot(int slot_idx) { (void)slot_idx; }
void feedback_reset_slot(int slot_idx) { (void)slot_idx; }
void dyneq_reset_slot(int slot_idx) { (void)slot_idx; }

int qspi_ro_read(uint32_t off, uint8_t *dst, uint32_t len) {
    if (off < EQS_FLASH_OFF || off + len > EQS_FLASH_OFF + EQS_IMG_BYTES) return 0;
    memcpy(dst, g_flash + (off - EQS_FLASH_OFF), len);
    return 1;
}
int qspi_write_sector_verified(uint32_t off, const uint8_t *data, uint32_t len) {
    if (off < EQS_FLASH_OFF || (off - EQS_FLASH_OFF) % 4096u || off + 4096u > EQS_FLASH_OFF + EQS_IMG_BYTES || len > 4096u) return 0;
    memset(g_flash + (off - EQS_FLASH_OFF), 0xFF, 4096u);
    memcpy(g_flash + (off - EQS_FLASH_OFF), data, len);
    g_flash_writes++;
    return 1;
}
uint32_t qspi_crc32_update(uint32_t c, const uint8_t *d, uint32_t n) {
    for (uint32_t i = 0; i < n; i++) {
        c ^= d[i];
        for (int k = 0; k < 8; k++) c = (c >> 1) ^ (0xEDB88320u & (0u - (c & 1u)));
    }
    return c;
}
int preset_store_ready(void) { return 0; }
preset_v2_t *preset_store_slot(int slot) { (void)slot; return 0; }
void preset_store_mark_slot_dirty(int slot) { (void)slot; }

static eq_ext_cfg_t cfg_with(uint8_t gain0) {
    eq_ext_cfg_t c;
    fx_eq_ext_default(&c);
    c.bands[0].gain_cc = gain0;
    return c;
}
static uint8_t live_gain(int sidx) { eq_ext_cfg_t c; eqs_live_get(sidx, 0, &c); return c.bands[0].gain_cc; }
static uint8_t engine_gain(int sidx) {
    eq_slot_cache_t *ec = g_eq_slots ? &g_eq_slots[sidx] : &g_eq_fallback;
    return ec->cfg.bands[0].gain_cc;
}
static uint8_t slot_gain(int slot, int sidx, const eq_ext_cfg_t *legacy) {
    eq_ext_cfg_t c;
    eqs_slot_get(slot, sidx, legacy, &c);
    return c.bands[0].gain_cc;
}

static void fresh(void) {
    if (!g_eq_slots) g_eq_slots = calloc(FX_ASSIGNABLE_SLOTS, sizeof(*g_eq_slots));
    fx_set_eq_ext(NULL);
    fx_reset_pre_time_state();
    eqs_init();
    memset(g_flash, 0xFF, sizeof(g_flash));
    g_flash_writes = 0;
}

static float measure_eq_db(int sidx, uint8_t sub_model, float hz) {
    memset(&g_slot_fx[sidx], 0, sizeof(g_slot_fx[sidx]));
    fx_block_t b = { 1u, (uint8_t)((FXCAT_EQ << 3) | (sub_model & 7u)), { 64u, 64u, 64u, 64u } };
    double in_e = 0.0, out_e = 0.0;
    long t = 0;
    for (int blk = 0; blk < 160; blk++) {
        float l[48], r[48];
        for (int i = 0; i < 48; i++) {
            float x = 0.2f * sinf(6.2831853f * hz * (float)(t + i) / 48000.0f);
            l[i] = r[i] = x;
            if (blk >= 60) in_e += (double)x * (double)x;
        }
        fx_process_eq(sidx, l, r, still(&b));
        if (blk >= 60) {
            for (int i = 0; i < 48; i++) out_e += (double)l[i] * (double)l[i];
        }
        t += 48;
    }
    return (float)(10.0 * log10((out_e + 1e-18) / (in_e + 1e-18)));
}

static void a_legacy_preset_plays_its_one_setting_on_every_block(void) {
    printf("a legacy preset before v1.3.77: every block plays the preset's setting\n");
    fresh();
    eq_ext_cfg_t legacy = cfg_with(40);
    eqs_slot_load(3, &legacy);
    eqs_live_apply();
    for (int b = 0; b < (int)EQS_BLOCKS; b++) CHECK(live_gain(b) == 40 && engine_gain(b) == 40);
    CHECK(!eqs_live_differs(3, &legacy));
}

static void each_block_keeps_its_own_and_saving_keeps_only_what_differs(void) {
    printf("each block keeps its own setting; a save keeps the ones that differ from the preset's\n");
    fresh();
    eq_ext_cfg_t legacy = cfg_with(40);
    eqs_slot_load(2, &legacy);
    eqs_live_apply();
    eq_ext_cfg_t a = cfg_with(70), b = cfg_with(90);
    eqs_live_set(3, &a);
    eqs_live_set(8, &b);
    CHECK(engine_gain(3) == 70 && engine_gain(8) == 90 && engine_gain(0) == 40);
    CHECK(eqs_live_differs(2, &legacy));
    /* dsp_eq_ext_save: the preset's setting becomes the first Multiband EQ block's (say block 8) */
    eq_ext_cfg_t first = b;
    eqs_slot_save(2, &first);
    CHECK((eqs_rec(2, 8)->flags & EQ_FLAG_VALID) == 0u); /* same as the preset's: no record */
    CHECK((eqs_rec(2, 3)->flags & EQ_FLAG_VALID) != 0u);
    CHECK((eqs_rec(2, 0)->flags & EQ_FLAG_VALID) != 0u); /* 40 differs from 90 now */
    CHECK(!eqs_live_differs(2, &first));
    CHECK(slot_gain(2, 3, &first) == 70 && slot_gain(2, 8, &first) == 90 && slot_gain(2, 0, &first) == 40);
    /* Another preset and back */
    eqs_slot_load(5, &legacy);
    CHECK(live_gain(3) == 40);
    eqs_slot_load(2, &first);
    CHECK(live_gain(3) == 70 && live_gain(8) == 90 && live_gain(0) == 40);
}

static void two_multiband_eq_blocks_process_independently(void) {
    printf("two multiband EQ blocks process independent curves in fx_process_eq\n");
    fresh();
    int s_eq  = fx_slot_index(FX_EQ);
    int s_mod = fx_slot_index(FX_MOD);

    eq_ext_cfg_t boost_lo, cut_lo;
    fx_eq_ext_default(&boost_lo);
    boost_lo.bands[0].gain_cc = 127u; /* +12 dB at 31.25 Hz (ISO 10-band GEQ mode 5) */
    fx_eq_ext_default(&cut_lo);
    cut_lo.bands[0].gain_cc = 0u;     /* -12 dB at 31.25 Hz */

    eqs_live_set(s_eq, &boost_lo);
    eqs_live_set(s_mod, &cut_lo);

    float g_eq  = measure_eq_db(s_eq,  5u, 31.25f);
    float g_mod = measure_eq_db(s_mod, 5u, 31.25f);
    printf("  slot %d = %+.1f dB, slot %d = %+.1f dB @ 31.25 Hz\n", s_eq, g_eq, s_mod, g_mod);
    CHECK(g_eq > 8.0f && g_mod < -8.0f);
}

static void an_old_editor_sets_every_block(void) {
    printf("an editor before v1.3.77 (no block): every block gets the setting\n");
    fresh();
    eq_ext_cfg_t legacy = cfg_with(40), x = cfg_with(55);
    eqs_slot_load(0, &legacy);
    eqs_live_set(4, &x);
    eqs_live_set_all(&legacy);
    for (int b = 0; b < (int)EQS_BLOCKS; b++) CHECK(live_gain(b) == 40);
    eqs_slot_set(1, 4, &x);
    eqs_slot_set_all(1);
    CHECK(slot_gain(1, 4, &legacy) == 40);
}

static void copy_clear_and_bad_input(void) {
    printf("copy and clear a slot; bad slots and blocks do nothing\n");
    fresh();
    eq_ext_cfg_t legacy = cfg_with(40), x = cfg_with(66);
    eqs_slot_set(1, 2, &x);
    eqs_slot_copy(1, 9);
    CHECK(slot_gain(9, 2, &legacy) == 66);
    eqs_slot_clear(1);
    CHECK(slot_gain(1, 2, &legacy) == 40 && slot_gain(9, 2, &legacy) == 66);
    eqs_slot_set(16, 0, &x);
    eqs_slot_set(0, 10, &x);
    eqs_live_set(-1, &x);
    eqs_slot_copy(0, 16);
    CHECK(slot_gain(0, 0, &legacy) == 40);
    eq_ext_cfg_t bad = x;
    bad.bands[1].gain_cc = 0xFF; /* not 7-bit: cleaned */
    eqs_live_set(1, &bad);
    eq_ext_cfg_t got;
    eqs_live_get(1, 0, &got);
    CHECK(got.bands[1].gain_cc == 0x7F);
}

static void flash_round_trip_and_drafts_keep_what_flash_holds(void) {
    printf("flash: saved settings come back at boot; slots with unsaved edits keep what flash holds\n");
    fresh();
    eq_ext_cfg_t legacy = cfg_with(40), a = cfg_with(70), b = cfg_with(90);
    eqs_slot_set(0, 1, &a);
    eqs_slot_set(7, 9, &b);
    CHECK(eqs_save_flash(0));
    CHECK(g_flash_writes == 1);
    eqs_init();
    eqs_load_flash(0);
    CHECK(slot_gain(0, 1, &legacy) == 70 && slot_gain(7, 9, &legacy) == 90 && slot_gain(7, 1, &legacy) == 40);
    /* Slot 7 has unsaved edits: a save of slot 0 leaves what flash holds for 7 */
    eq_ext_cfg_t c = cfg_with(20);
    eqs_slot_set(7, 9, &c);
    eqs_slot_set(0, 1, &c);
    CHECK(eqs_save_flash(1u << 7));
    eqs_init();
    eqs_load_flash(0);
    CHECK(slot_gain(0, 1, &legacy) == 20 && slot_gain(7, 9, &legacy) == 90);
    /* A broken image is ignored */
    g_flash[20] ^= 0x01;
    eqs_init();
    eqs_load_flash(0);
    CHECK(slot_gain(0, 1, &legacy) == 40);
}

static void every_record_fits_in_two_sectors(void) {
    printf("all 16 slots x 10 blocks with their own setting: two sectors, all back\n");
    fresh();
    for (int s = 0; s < 16; s++) for (int b = 0; b < (int)EQS_BLOCKS; b++) {
        eq_ext_cfg_t c = cfg_with((uint8_t)((s * 7 + b) & 0x7F));
        eqs_slot_set(s, b, &c);
    }
    CHECK(eqs_save_flash(0));
    CHECK(g_flash_writes == 2);
    eqs_init();
    eqs_load_flash(0);
    eq_ext_cfg_t legacy = cfg_with(127);
    int ok = 1;
    for (int s = 0; s < 16; s++) for (int b = 0; b < (int)EQS_BLOCKS; b++) ok &= slot_gain(s, b, &legacy) == (uint8_t)((s * 7 + b) & 0x7F);
    CHECK(ok);
}

static void wire_round_trip(void) {
    printf("wire format: 32 bytes, 7-bit, round trip\n");
    eq_ext_cfg_t a = cfg_with(99), b;
    a.level_cc = 52u;
    a.flags = EQ_FLAG_LOW_SHELF | EQ_FLAG_PARAM5 | EQ_FLAG_VALID;
    uint8_t w[EQ_WIRE_LEN];
    eq_to_wire(&a, w);
    for (unsigned i = 0; i < EQ_WIRE_LEN; i++) CHECK(!(w[i] & 0x80u));
    eq_from_wire(&b, w);
    CHECK((b.flags & EQ_FLAG_VALID) != 0u && memcmp(&a, &b, sizeof(a)) == 0);
}

int main(void) {
    a_legacy_preset_plays_its_one_setting_on_every_block();
    each_block_keeps_its_own_and_saving_keeps_only_what_differs();
    two_multiband_eq_blocks_process_independently();
    an_old_editor_sets_every_block();
    copy_clear_and_bad_input();
    flash_round_trip_and_drafts_keep_what_flash_holds();
    every_record_fits_in_two_sectors();
    wire_round_trip();
    printf(g_fail ? "test_eq_store: FAILED\n" : "test_eq_store: all passed\n");
    return g_fail;
}
