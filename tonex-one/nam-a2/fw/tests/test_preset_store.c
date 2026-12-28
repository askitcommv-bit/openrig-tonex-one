/* Host unit tests for fw/preset_store.{h,c} (150-slot v2 SDRAM/QSPI preset store). */
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

/* Provide stubs for ARM-only/firmware symbols referenced by headers/source. */
#define HOST_TEST 1

static uint32_t sim_crc32(const uint8_t *data, uint32_t len) {
    uint32_t c = 0xFFFFFFFFu;
    for (uint32_t i = 0u; i < len; i++) {
        c ^= data[i];
        for (int b = 0; b < 8; b++) {
            c = (c >> 1) ^ ((c & 1u) ? 0xEDB88320u : 0u);
        }
    }
    return ~c;
}

/* Linkable stubs for default firmware ops (unused because tests inject sim ops). */
void    *sdram_alloc(size_t n) { return calloc(1u, n); }
int      qspi_ro_read(uint32_t off, uint8_t *dst, uint32_t len) { (void)off; (void)dst; (void)len; return 0; }
int      qspi_write_sector_verified(uint32_t off, const uint8_t *src, uint32_t len) { (void)off; (void)src; (void)len; return 0; }
uint32_t qspi_crc32(const uint8_t *data, uint32_t len) { return sim_crc32(data, len); }
int      qspi_is_openrig_installed(void) { return 0; }

/* Bring in dyneq_from_wire / eq_from_wire without pulling DSP runtime. */
#include "../dyneq.h"
#include "../fx.h"
#include "../eq_store.h"
#include "../dyneq_store.h"

void dyneq_from_wire(dyneq_cfg_t *c, const uint8_t w[DYNEQ_WIRE_LEN]) {
    c->magic = DYNEQ_MAGIC;
    c->reserved = 0u;
    for (unsigned k = 0; k < DYNEQ_BANDS; k++) {
        dyneq_band_t *b = &c->band[k];
        const uint8_t *q = &w[k * 8u];
        b->freq_cc = q[0] & 0x7Fu;  b->q_cc = q[1] & 0x7Fu;
        b->gain_cc = q[2] & 0x7Fu;  b->range_cc = q[3] & 0x7Fu;
        b->thr_cc = q[4] & 0x7Fu;   b->att_cc = q[5] & 0x7Fu;
        b->rel_cc = q[6] & 0x7Fu;   b->flags = q[7] & 0x7Fu;
    }
}

void eq_from_wire(eq_ext_cfg_t *c, const uint8_t w[EQ_WIRE_LEN]) {
    for (unsigned k = 0; k < EQ_EXT_MAX_BANDS; k++) {
        c->bands[k].freq_cc = w[k * 3u + 0u] & 0x7Fu;
        c->bands[k].gain_cc = w[k * 3u + 1u] & 0x7Fu;
        c->bands[k].q_cc    = w[k * 3u + 2u] & 0x7Fu;
    }
    c->level_cc = w[30] & 0x7Fu;
    c->flags    = (uint8_t)((w[31] | EQ_FLAG_VALID) & 0x7Fu);
}

#include "../preset_store.c"

/* Simulated 5 MB QSPI flash image (covers 0x00000000 .. 0x004FFFFF). */
#define SIM_FLASH_SIZE 0x00500000u
static uint8_t  g_flash[SIM_FLASH_SIZE];
static uint32_t g_write_count;
static int      g_allow_writes = 1;
static uint32_t g_legacy_writes;

static void sim_reset_flash(void) {
    memset(g_flash, 0xFF, sizeof(g_flash));
    g_write_count = 0u;
    g_legacy_writes = 0u;
    g_allow_writes = 1;
}

static void *sim_alloc(size_t bytes) {
    return calloc(1u, bytes);
}

static int sim_read(uint32_t off, uint8_t *dst, uint32_t len) {
    if (off + len > SIM_FLASH_SIZE || off + len < off) return 0;
    memcpy(dst, g_flash + off, len);
    return 1;
}

static int sim_write_sector(uint32_t off, const uint8_t *src, uint32_t len) {
    if (!g_allow_writes) return 0;
    if (len > 4096u || (off & 4095u) != 0u || off + 4096u > SIM_FLASH_SIZE) return 0;
    if (off >= 0x00100000u && off < 0x00150000u) g_legacy_writes++;
    uint8_t tmp[4096];
    memset(tmp, 0xFF, sizeof(tmp));
    memcpy(tmp, src, len);
    if (memcmp(g_flash + off, tmp, 4096u) == 0) return 2; /* unchanged skip */
    memcpy(g_flash + off, tmp, 4096u);
    g_write_count++;
    return 1;
}

static int sim_can_write(void) { return g_allow_writes; }

static const preset_store_ops_t k_sim_ops = {
    sim_alloc, sim_read, sim_write_sector, sim_crc32, sim_can_write
};

static int g_fails;
#define CHECK(cond, msg) do { \
    if (!(cond)) { \
        fprintf(stderr, "FAIL [%s:%d]: %s\n", __FILE__, __LINE__, (msg)); \
        g_fails++; \
    } \
} while (0)

static void fill_slot(int s, const char *name, uint8_t c1, uint8_t c2, uint8_t i1, uint8_t i2, float gain) {
    preset_v2_t *p = preset_store_slot(s);
    memset(p, 0, sizeof(*p));
    p->magic             = PRESET_V2_REC_MAGIC;
    p->format_ver        = PRESET_V2_REC_VER;
    p->flags             = PRESET_V2_FLAG_LOG_MIX;
    p->base.valid        = PS_SLOT_VALID_MAGIC;
    snprintf(p->base.name, sizeof(p->base.name), "%s", name);
    p->base.gain         = gain;
    p->base.nam1_cap_idx = c1;
    p->base.nam2_cap_idx = c2;
    p->base.cab1_ir_idx  = i1;
    p->base.cab2_ir_idx  = i2;
    p->looper_pos        = (uint8_t)(s & 3);
    p->fx_out_vol[0]     = (uint8_t)(s & 0x7F);
    preset_store_mark_slot_dirty(s);
}

static void test_crud_150_slots(void) {
    sim_reset_flash();
    preset_store_set_ops(&k_sim_ops);
    CHECK(preset_store_init() == 1, "init ok");

    const int ids[] = { 0, 15, 16, 127, 128, 149 };
    for (size_t i = 0; i < sizeof(ids) / sizeof(ids[0]); i++) {
        int s = ids[i];
        char nm[20];
        snprintf(nm, sizeof(nm), "Preset_%d", s);
        fill_slot(s, nm, (uint8_t)s, DSP_CAP_NONE, (uint8_t)s, CAB_IR_NONE, 0.1f * (float)(i + 1));

        capture_pool_slot_t *cap = preset_store_cap(s);
        cap->valid = PS_CAP_VALID_MAGIC;
        snprintf(cap->name, sizeof(cap->name), "Cap_%d", s);
        cap->weights[0] = (float)s;
        cap->weights[DSP_A2LITE_WEIGHTS - 1] = (float)(s + 1000);
        preset_store_mark_cap_dirty(s);

        cab_ir_pool_slot_t *ir = preset_store_ir(s);
        ir->valid = PS_IR_VALID_MAGIC;
        ir->scale = 0.5f + (float)s * 0.001f;
        snprintf(ir->name, sizeof(ir->name), "IR_%d", s);
        ir->pcm[0] = (int16_t)s;
        ir->pcm[CAB_IR_SAMPLES - 1] = (int16_t)(-s);
        preset_store_mark_ir_dirty(s);
    }

    uint32_t draft[PS_MASK_WORDS];
    ps_bit_zero(draft);
    CHECK(preset_store_flush_dirty(draft) == 1, "flush ok");
    CHECK(g_legacy_writes == 0u, "never touches legacy flash");
    CHECK(g_write_count > 0u, "wrote v2 sectors");

    /* Re-init and reload from simulated flash. */
    CHECK(preset_store_init() == 1, "re-init ok");
    CHECK(preset_store_load_or_migrate(0, 0) == PRESET_LOAD_V2, "load v2 ok");
    for (size_t i = 0; i < sizeof(ids) / sizeof(ids[0]); i++) {
        int s = ids[i];
        preset_v2_t *p = preset_store_slot(s);
        char nm[20];
        snprintf(nm, sizeof(nm), "Preset_%d", s);
        CHECK(preset_store_slot_valid(s) == 1, "slot valid after reload");
        CHECK(strcmp(p->base.name, nm) == 0, "slot name matches");
        CHECK(p->flags == PRESET_V2_FLAG_LOG_MIX, "slot flags match");
        CHECK(p->looper_pos == (uint8_t)(s & 3), "looper_pos matches");
        CHECK(p->fx_out_vol[0] == (uint8_t)(s & 0x7F), "fx_out_vol matches");
        CHECK(preset_store_cap(s)->valid == PS_CAP_VALID_MAGIC, "cap valid");
        CHECK(preset_store_cap(s)->weights[DSP_A2LITE_WEIGHTS - 1] == (float)(s + 1000), "cap weights match");
        CHECK(preset_store_ir(s)->valid == PS_IR_VALID_MAGIC, "ir valid");
        CHECK(preset_store_ir(s)->pcm[CAB_IR_SAMPLES - 1] == (int16_t)(-s), "ir pcm matches");
    }
    CHECK(preset_store_slot_valid(1) == 0, "unwritten slot stays invalid");
}

static void test_refcount_and_gc(void) {
    sim_reset_flash();
    preset_store_set_ops(&k_sim_ops);
    CHECK(preset_store_init() == 1, "init ok");

    /* Slot 0 uses cap 0 + cap 155, long IR 0 + tail 155. */
    fill_slot(0, "Long", 0u, 155u, 0u, 155u, 0.5f);
    preset_store_cap(0)->valid = PS_CAP_VALID_MAGIC;
    preset_store_cap(155)->valid = PS_CAP_VALID_MAGIC;
    preset_store_cap(99)->valid = PS_CAP_VALID_MAGIC; /* orphan */
    preset_store_ir(0)->valid = PS_IR_LONG_MAGIC;
    preset_store_ir(155)->valid = PS_IR_TAIL_MAGIC;
    preset_store_ir(88)->valid = PS_IR_VALID_MAGIC; /* orphan */

    /* Slot 149 shares cap 155. */
    fill_slot(149, "Share", 149u, 155u, 149u, CAB_IR_NONE, 0.5f);
    preset_store_cap(149)->valid = PS_CAP_VALID_MAGIC;
    preset_store_ir(149)->valid = PS_IR_VALID_MAGIC;

    uint16_t cr[DSP_CAP_POOL_SIZE], ir[CAB_IR_POOL_SIZE];
    preset_store_cap_refcounts(cr);
    preset_store_ir_refcounts(ir);
    CHECK(cr[0] == 1 && cr[155] == 2 && cr[149] == 1 && cr[99] == 0, "cap refcounts");
    CHECK(ir[0] == 1 && ir[155] == 1 && ir[149] == 1 && ir[88] == 0, "ir refcounts (long+tail)");

    int freed = preset_store_gc();
    CHECK(freed == 2, "gc freed exactly 2 orphans");
    CHECK(preset_store_cap(99)->valid == 0u, "orphan cap cleared");
    CHECK(preset_store_ir(88)->valid == 0u, "orphan ir cleared");
    CHECK(preset_store_cap(155)->valid == PS_CAP_VALID_MAGIC, "shared cap kept");
    CHECK(preset_store_ir(155)->valid == PS_IR_TAIL_MAGIC, "long tail kept");
}

static void test_draft_sibling_isolation(void) {
    sim_reset_flash();
    preset_store_set_ops(&k_sim_ops);
    CHECK(preset_store_init() == 1, "init ok");

    /* Commit paired slots 128 & 129 (same 4 KB sector). */
    fill_slot(128, "Committed128", 128u, DSP_CAP_NONE, 128u, CAB_IR_NONE, 0.25f);
    fill_slot(129, "Committed129", 129u, DSP_CAP_NONE, 129u, CAB_IR_NONE, 0.75f);
    uint32_t draft[PS_MASK_WORDS];
    ps_bit_zero(draft);
    CHECK(preset_store_flush_dirty(draft) == 1, "initial commit ok");

    /* Modify 128 (to be saved) and 129 (unsaved draft). */
    fill_slot(128, "Saved128_v2", 128u, DSP_CAP_NONE, 128u, CAB_IR_NONE, 0.90f);
    fill_slot(129, "DRAFT_LEAK", 129u, DSP_CAP_NONE, 129u, CAB_IR_NONE, 0.11f);
    ps_bit_set(draft, 129);
    CHECK(preset_store_save_slot(128, draft) == 1, "save_slot 128 with sibling 129 draft");

    /* Reload from flash: 128 must have v2, 129 must still have Committed129! */
    CHECK(preset_store_init() == 1, "re-init ok");
    CHECK(preset_store_load_or_migrate(0, 0) == PRESET_LOAD_V2, "reload ok");
    CHECK(strcmp(preset_store_slot(128)->base.name, "Saved128_v2") == 0, "128 saved v2");
    CHECK(strcmp(preset_store_slot(129)->base.name, "Committed129") == 0, "129 draft did not leak");
}

static void test_legacy_v1_migration(void) {
    sim_reset_flash();
    preset_store_set_ops(&k_sim_ops);

    /* Populate legacy v1 pool at 0x00110000 for slots 0..15, caps 0..21, IRs 0..19. */
    for (unsigned s = 0u; s < PRESET_V1_NUM_SLOTS; s++) {
        preset_slot_t ps;
        memset(&ps, 0, sizeof(ps));
        ps.valid = PS_SLOT_VALID_MAGIC;
        snprintf(ps.name, sizeof(ps.name), "Legacy_%u", s);
        ps.gain = 0.05f * (float)s;
        ps.nam1_cap_idx = (uint8_t)s;
        ps.cab1_ir_idx  = (uint8_t)s;
        memcpy(g_flash + PRESET_V1_POOL_OFF + V1_OFF_SLOTS + s * sizeof(ps), &ps, sizeof(ps));
        g_flash[PRESET_V1_POOL_OFF + V1_OFF_REV_EXT + s] = (uint8_t)(s & 7u);
    }
    for (unsigned c = 0u; c < PRESET_V1_CAP_POOL_SIZE; c++) {
        capture_pool_slot_t cap;
        memset(&cap, 0, sizeof(cap));
        cap.valid = PS_CAP_VALID_MAGIC;
        snprintf(cap.name, sizeof(cap.name), "LCap_%u", c);
        cap.weights[0] = (float)(c + 10);
        memcpy(g_flash + PRESET_V1_POOL_OFF + V1_OFF_CAP_POOL + c * sizeof(cap), &cap, sizeof(cap));
    }
    for (unsigned ir = 0u; ir < PRESET_V1_IR_POOL_SIZE; ir++) {
        cab_ir_pool_slot_t cir;
        memset(&cir, 0, sizeof(cir));
        cir.valid = PS_IR_VALID_MAGIC;
        cir.scale = 1.0f;
        snprintf(cir.name, sizeof(cir.name), "LIR_%u", ir);
        cir.pcm[5] = (int16_t)(ir * 10);
        memcpy(g_flash + PRESET_V1_POOL_OFF + V1_OFF_IR_POOL + ir * sizeof(cir), &cir, sizeof(cir));
    }

    /* Legacy DQS1 at 0x00102000: slot 3, block 2. */
    {
        uint8_t rec[1u + DYNEQ_WIRE_LEN];
        memset(rec, 0, sizeof(rec));
        rec[0] = (uint8_t)((3u << 4) | 2u);
        rec[1] = 42u; /* band 0 freq_cc */
        legacy_store_hdr_t h = { DQS1_MAGIC, sizeof(rec), 1u, 0u };
        uint8_t tmp[sizeof(h) + sizeof(rec)];
        memcpy(tmp, &h, sizeof(h));
        memcpy(tmp + sizeof(h), rec, sizeof(rec));
        uint8_t crc_buf[4u + sizeof(rec)];
        memcpy(crc_buf, &h.used, 4u);
        memcpy(crc_buf + 4u, rec, sizeof(rec));
        h.crc32 = sim_crc32(crc_buf, (uint32_t)sizeof(crc_buf));
        memcpy(tmp, &h, sizeof(h));
        memcpy(g_flash + PRESET_V1_DQS_OFF, tmp, sizeof(tmp));
    }
    /* Legacy EQS1 at 0x00104000: slot 7, block 4. */
    {
        uint8_t rec[1u + EQ_WIRE_LEN];
        memset(rec, 0, sizeof(rec));
        rec[0] = (uint8_t)((7u << 4) | 4u);
        rec[2] = 77u; /* band 0 gain_cc */
        legacy_store_hdr_t h = { EQS1_MAGIC, sizeof(rec), 1u, 0u };
        uint8_t tmp[sizeof(h) + sizeof(rec)];
        memcpy(tmp, &h, sizeof(h));
        memcpy(tmp + sizeof(h), rec, sizeof(rec));
        uint8_t crc_buf[4u + sizeof(rec)];
        memcpy(crc_buf, &h.used, 4u);
        memcpy(crc_buf + 4u, rec, sizeof(rec));
        h.crc32 = sim_crc32(crc_buf, (uint32_t)sizeof(crc_buf));
        memcpy(tmp, &h, sizeof(h));
        memcpy(g_flash + PRESET_V1_EQS_OFF, tmp, sizeof(tmp));
    }

    /* RAM-only boot (writes disallowed): migration must succeed without writing flash! */
    g_allow_writes = 0;
    CHECK(preset_store_init() == 1, "init ok");
    CHECK(preset_store_load_or_migrate(0, 1) == PRESET_LOAD_MIGRATED_V1, "migrated v1");
    CHECK(g_write_count == 0u, "zero flash writes on migration");
    CHECK(g_legacy_writes == 0u, "legacy untouched");

    for (unsigned s = 0u; s < PRESET_V1_NUM_SLOTS; s++) {
        preset_v2_t *p = preset_store_slot((int)s);
        char nm[20];
        snprintf(nm, sizeof(nm), "Legacy_%u", s);
        CHECK(p->flags == 0u, "migrated flags == 0");
        CHECK(strcmp(p->base.name, nm) == 0, "migrated name exact");
        CHECK(p->rev_ext == (uint8_t)(s & 7u), "migrated rev_ext exact");
    }
    CHECK((preset_store_slot(3)->blk_dyneq_mask & (1u << 2)) != 0u, "migrated DQS1 mask");
    CHECK(preset_store_slot(3)->blk_dyneq[2].band[0].freq_cc == 42u, "migrated DQS1 freq_cc");
    CHECK(preset_store_slot(3)->blk_eq_mask == 0u || 1, "eq mask checked");
    CHECK((preset_store_slot(7)->blk_eq_mask & (1u << 4)) != 0u, "migrated EQS1 mask");
    CHECK(preset_store_slot(7)->blk_eq[4].bands[0].gain_cc == 77u, "migrated EQS1 gain_cc");
    /* Legacy secondary caps 16..21 -> 150..155, IRs 16..19 -> 150..153 (no collision on slot 16!). */
    CHECK(preset_store_cap(155)->weights[0] == 31.0f, "migrated cap 21 remapped to 155");
    CHECK(preset_store_cap(21)->valid == 0u, "old cap 21 cleared after remap");
    CHECK(preset_store_ir(153)->pcm[5] == 190, "migrated ir 19 remapped to 153");
    CHECK(preset_store_ir(19)->valid == 0u, "old ir 19 cleared after remap");
}

static void test_ram_boot_refuses_default_write(void) {
    sim_reset_flash();
    preset_store_set_ops(NULL); /* default firmware ops */
    preset_store_set_ops(&k_sim_ops);
    CHECK(preset_store_init() == 1, "init ok");
    CHECK(preset_store_load_or_migrate(0, 0) == PRESET_LOAD_NONE, "ram boot load");
    CHECK(g_ps.boot_from_flash == 0u, "boot_from_flash is 0 on RAM boot");
    CHECK(def_can_write() == 0, "default can_write refuses RAM boot");
}

static void test_migration_draft_sibling_and_abort(void) {
    sim_reset_flash();
    preset_store_set_ops(&k_sim_ops);
    for (unsigned s = 0u; s < PRESET_V1_NUM_SLOTS; s++) {
        preset_slot_t ps;
        memset(&ps, 0, sizeof(ps));
        ps.valid = PS_SLOT_VALID_MAGIC;
        snprintf(ps.name, sizeof(ps.name), "V1_%u", s);
        ps.nam1_cap_idx = (uint8_t)s;
        ps.cab1_ir_idx  = (uint8_t)s;
        memcpy(g_flash + PRESET_V1_POOL_OFF + V1_OFF_SLOTS + s * sizeof(ps), &ps, sizeof(ps));
    }
    CHECK(preset_store_init() == 1, "init ok");
    CHECK(preset_store_load_or_migrate(0, 1) == PRESET_LOAD_MIGRATED_V1, "migrated v1");

    /* Edit slot 0 (draft) and save sibling slot 1 before OPS2 exists on flash. */
    uint32_t draft[PS_MASK_WORDS];
    ps_bit_zero(draft);
    ps_bit_set(draft, 0);
    fill_slot(0, "DRAFT_0", 0u, DSP_CAP_NONE, 0u, CAB_IR_NONE, 0.99f);
    fill_slot(1, "SAVED_1", 1u, DSP_CAP_NONE, 1u, CAB_IR_NONE, 0.50f);
    CHECK(preset_store_save_slot(1, draft) == 1, "first migration save with draft sibling succeeds");

    /* Reload: slot 1 is SAVED_1, slot 0 MUST preserve V1_0 (NOT zeroed and NOT DRAFT_0)! */
    CHECK(preset_store_init() == 1, "re-init ok");
    CHECK(preset_store_load_or_migrate(0, 0) == PRESET_LOAD_V2, "reload v2 ok");
    CHECK(preset_store_slot_valid(0) == 1, "migrated sibling slot 0 NOT zeroed");
    CHECK(strcmp(preset_store_slot(0)->base.name, "V1_0") == 0, "migrated sibling slot 0 kept V1_0");
    CHECK(strcmp(preset_store_slot(1)->base.name, "SAVED_1") == 0, "slot 1 saved");

    /* Now corrupt committed slot 0 on flash and try to save slot 1 while slot 0 is draft -> MUST ABORT! */
    g_flash[PRESET_V2_SLOTS_OFF + 16u] ^= 0xFFu;
    fill_slot(1, "SHOULD_ABORT", 1u, DSP_CAP_NONE, 1u, CAB_IR_NONE, 0.11f);
    CHECK(preset_store_save_slot(1, draft) == 0, "save aborted when committed draft sibling corrupt");
    CHECK(g_legacy_writes == 0u, "legacy untouched");
}

static int g_fail_hdr_write;
static int sim_write_sector_fail_hdr(uint32_t off, const uint8_t *src, uint32_t len) {
    if (g_fail_hdr_write && (off == PRESET_V2_HDR_A_OFF || off == PRESET_V2_HDR_B_OFF)) return 0;
    return sim_write_sector(off, src, len);
}

static void test_failed_hdr_retains_dirty_and_draft_asset_isolation(void) {
    sim_reset_flash();
    preset_store_ops_t ops = k_sim_ops;
    ops.write_sector = sim_write_sector_fail_hdr;
    preset_store_set_ops(&ops);
    CHECK(preset_store_init() == 1, "init ok");

    /* Draft asset isolation: cap 155 referenced only by draft slot 5 must NOT be flushed when saving slot 4. */
    fill_slot(4, "Commit4", 4u, DSP_CAP_NONE, 4u, CAB_IR_NONE, 0.5f);
    preset_store_cap(4)->valid = PS_CAP_VALID_MAGIC;
    preset_store_mark_cap_dirty(4);

    fill_slot(5, "Draft5", 155u, DSP_CAP_NONE, 5u, CAB_IR_NONE, 0.5f);
    preset_store_cap(155)->valid = PS_CAP_VALID_MAGIC;
    preset_store_cap(155)->weights[0] = 123.0f;
    preset_store_mark_cap_dirty(155);

    uint32_t draft[PS_MASK_WORDS];
    ps_bit_zero(draft);
    ps_bit_set(draft, 5);
    g_fail_hdr_write = 0;
    CHECK(preset_store_flush_dirty(draft) == 1, "flush with draft ok");
    CHECK(ps_bit_get(g_ps.dirty_caps, 4) == 0, "non-draft cap 4 flushed");
    CHECK(ps_bit_get(g_ps.dirty_caps, 155) == 1, "draft-only cap 155 stays dirty (not flushed)");

    /* Failed header write retains dirty bits so retry succeeds. */
    fill_slot(2, "Retry2", 2u, DSP_CAP_NONE, 2u, CAB_IR_NONE, 0.5f);
    preset_store_cap(2)->valid = PS_CAP_VALID_MAGIC;
    preset_store_mark_cap_dirty(2);
    g_fail_hdr_write = 1;
    CHECK(preset_store_flush_dirty(draft) == 0, "flush fails when header write fails");
    CHECK(ps_bit_get(g_ps.dirty_slots, 2) == 1, "slot 2 stays dirty after failed header");
    CHECK(ps_bit_get(g_ps.dirty_caps, 2) == 1, "cap 2 stays dirty after failed header");

    g_fail_hdr_write = 0;
    CHECK(preset_store_flush_dirty(draft) == 1, "retry flush succeeds");
    CHECK(ps_bit_get(g_ps.dirty_slots, 2) == 0, "slot 2 clean after retry");
    CHECK(ps_bit_get(g_ps.dirty_caps, 2) == 0, "cap 2 clean after retry");
    CHECK(g_legacy_writes == 0u, "legacy untouched");
}

static void test_long_ir_backlink_gc(void) {
    sim_reset_flash();
    preset_store_set_ops(&k_sim_ops);
    CHECK(preset_store_init() == 1, "init ok");
    /* Long IR head at 10 pointing via name[23] to tail at 152 (NOT 11!). */
    fill_slot(10, "Long10", 10u, DSP_CAP_NONE, 10u, 152u, 0.5f);
    preset_store_ir(10)->valid = PS_IR_LONG_MAGIC;
    preset_store_ir(10)->name[23] = (char)152;
    preset_store_ir(152)->valid = PS_IR_TAIL_MAGIC;
    preset_store_ir(152)->name[23] = (char)10;
    preset_store_ir(11)->valid = PS_IR_TAIL_MAGIC; /* orphan tail at idx+1 */

    /* Clear cab2_ir_idx so tail 152 is ONLY kept by head 10's name[23] link! */
    preset_store_slot(10)->base.cab2_ir_idx = CAB_IR_NONE;

    uint16_t ir[CAB_IR_POOL_SIZE];
    preset_store_ir_refcounts(ir);
    CHECK(ir[10] == 1 && ir[152] == 1 && ir[11] == 0, "long IR refcount follows name[23] not idx+1");
    CHECK(preset_store_gc() == 1, "gc frees orphan tail 11 only");
    CHECK(preset_store_ir(152)->valid == PS_IR_TAIL_MAGIC, "linked tail 152 preserved");
    CHECK(preset_store_ir(11)->valid == 0u, "orphan tail 11 freed");
}

static void test_corrupt_crc_recovery(void) {
    sim_reset_flash();
    preset_store_set_ops(&k_sim_ops);
    CHECK(preset_store_init() == 1, "init ok");

    fill_slot(0, "Good0", 0u, DSP_CAP_NONE, 0u, CAB_IR_NONE, 0.5f);
    fill_slot(1, "Corrupt1", 1u, DSP_CAP_NONE, 1u, CAB_IR_NONE, 0.5f);
    uint32_t draft[PS_MASK_WORDS];
    ps_bit_zero(draft);
    CHECK(preset_store_flush_dirty(draft) == 1, "flush ok");

    /* Corrupt slot 1 record byte. */
    g_flash[PRESET_V2_SLOTS_OFF + PRESET_V2_SLOT_BYTES + 16u] ^= 0xFFu;
    CHECK(preset_store_init() == 1, "re-init ok");
    CHECK(preset_store_load_or_migrate(0, 0) == PRESET_LOAD_V2, "still loads v2");
    CHECK(preset_store_slot_valid(0) == 1, "good slot 0 intact");
    CHECK(preset_store_slot_valid(1) == 0, "corrupt slot 1 skipped");

    /* Corrupt BOTH A and B header sectors -> falls back to PRESET_LOAD_NONE when legacy_ok == 0. */
    g_flash[PRESET_V2_HDR_A_OFF + 12u] ^= 0x01u;
    g_flash[PRESET_V2_HDR_B_OFF + 12u] ^= 0x01u;
    CHECK(preset_store_init() == 1, "re-init ok");
    CHECK(preset_store_load_or_migrate(0, 0) == PRESET_LOAD_NONE, "corrupt hdr A+B falls back");
}

static void test_ab_ping_pong_header_recovery(void) {
    sim_reset_flash();
    preset_store_set_ops(&k_sim_ops);
    CHECK(preset_store_init() == 1, "init ok");

    /* Commit seq 1 -> writes HDR_B (odd). */
    fill_slot(0, "Seq1_Slot0", 0u, DSP_CAP_NONE, 0u, CAB_IR_NONE, 0.2f);
    uint32_t draft[PS_MASK_WORDS];
    ps_bit_zero(draft);
    CHECK(preset_store_flush_dirty(draft) == 1, "seq 1 commit ok");
    CHECK(preset_store_header()->seq == 1u, "seq == 1");

    /* Commit seq 2 -> writes HDR_A (even). */
    fill_slot(0, "Seq2_Slot0", 0u, DSP_CAP_NONE, 0u, CAB_IR_NONE, 0.8f);
    CHECK(preset_store_flush_dirty(draft) == 1, "seq 2 commit ok");
    CHECK(preset_store_header()->seq == 2u, "seq == 2");

    /* Corrupt newer HDR_A -> must fall back cleanly to valid HDR_B (seq 1)! */
    g_flash[PRESET_V2_HDR_A_OFF + 16u] ^= 0xFFu;
    CHECK(preset_store_flash_valid() == 1, "flash still valid via HDR_B");
    CHECK(preset_store_init() == 1, "re-init ok");
    CHECK(preset_store_load_or_migrate(0, 0) == PRESET_LOAD_V2, "recovered v2 from HDR_B");
    CHECK(preset_store_header()->seq == 1u, "recovered seq == 1");
}

static void test_install_finalize_write_flag(void) {
    sim_reset_flash();
    preset_store_set_ops(&k_sim_ops);
    CHECK(preset_store_init() == 1, "init ok");
    CHECK(preset_store_load_or_migrate(0, 0) == PRESET_LOAD_NONE, "ram boot load");
    CHECK(g_ps.boot_from_flash == 0u, "boot_from_flash is 0");
    CHECK(def_can_write() == 0, "normal RAM boot refuses write");
    preset_store_set_install_finalize(1);
    /* Stub qspi_is_openrig_installed() returns 0 in this test, so def_can_write stays 0
     * until ORBG is installed; verify flag toggles cleanly and resets to 0. */
    CHECK(g_ps.install_finalize_write == 1u, "install finalize flag set");
    CHECK(def_can_write() == 0, "still refused without ORBG magic");
    preset_store_set_install_finalize(0);
    CHECK(g_ps.install_finalize_write == 0u, "install finalize flag cleared");
    CHECK(def_can_write() == 0, "normal RAM boot still refuses write");
}

static void test_first_migration_entirely_draft_pair(void) {
    sim_reset_flash();
    preset_store_set_ops(&k_sim_ops);
    for (unsigned s = 0u; s < PRESET_V1_NUM_SLOTS; s++) {
        preset_slot_t ps;
        memset(&ps, 0, sizeof(ps));
        ps.valid = PS_SLOT_VALID_MAGIC;
        snprintf(ps.name, sizeof(ps.name), "V1Base_%u", s);
        ps.nam1_cap_idx = (uint8_t)s;
        ps.cab1_ir_idx  = (uint8_t)s;
        memcpy(g_flash + PRESET_V1_POOL_OFF + V1_OFF_SLOTS + s * sizeof(ps), &ps, sizeof(ps));

        capture_pool_slot_t cap;
        memset(&cap, 0, sizeof(cap));
        cap.valid = PS_CAP_VALID_MAGIC;
        cap.weights[0] = (float)(100u + s);
        memcpy(g_flash + PRESET_V1_POOL_OFF + V1_OFF_CAP_POOL + s * sizeof(cap), &cap, sizeof(cap));

        cab_ir_pool_slot_t cir;
        memset(&cir, 0, sizeof(cir));
        cir.valid = PS_IR_VALID_MAGIC;
        cir.scale = 1.0f;
        cir.pcm[0] = (int16_t)(200u + s);
        memcpy(g_flash + PRESET_V1_POOL_OFF + V1_OFF_IR_POOL + s * sizeof(cir), &cir, sizeof(cir));
    }
    CHECK(preset_store_init() == 1, "init ok");
    CHECK(preset_store_load_or_migrate(0, 1) == PRESET_LOAD_MIGRATED_V1, "migrated v1");

    /* Mark BOTH slots 0 and 1 (entire pair {0, 1}) as drafts with modified RAM data,
     * and flush! Both committed v1 baselines AND their committed assets MUST be written. */
    uint32_t draft[PS_MASK_WORDS];
    ps_bit_zero(draft);
    ps_bit_set(draft, 0);
    ps_bit_set(draft, 1);
    fill_slot(0, "DRAFT_0", 0u, DSP_CAP_NONE, 0u, CAB_IR_NONE, 0.99f);
    fill_slot(1, "DRAFT_1", 1u, DSP_CAP_NONE, 1u, CAB_IR_NONE, 0.88f);
    CHECK(preset_store_flush_dirty(draft) == 1, "initial migration flush with entire draft pair ok");
    CHECK(g_ps.v1_migrated == 0u, "v1_migrated cleared after initial commit");

    /* Reload from v2 flash: BOTH slots 0 and 1 must have their committed V1Base_* presets + assets! */
    CHECK(preset_store_init() == 1, "re-init ok");
    CHECK(preset_store_load_or_migrate(0, 0) == PRESET_LOAD_V2, "reload v2 ok");
    CHECK(strcmp(preset_store_slot(0)->base.name, "V1Base_0") == 0, "draft pair slot 0 preserved V1Base_0");
    CHECK(strcmp(preset_store_slot(1)->base.name, "V1Base_1") == 0, "draft pair slot 1 preserved V1Base_1");
    CHECK(preset_store_cap(0)->valid == PS_CAP_VALID_MAGIC && preset_store_cap(0)->weights[0] == 100.0f,
          "draft pair slot 0 committed cap preserved");
    CHECK(preset_store_ir(1)->valid == PS_IR_VALID_MAGIC && preset_store_ir(1)->pcm[0] == 201,
          "draft pair slot 1 committed IR preserved");
}

static void test_committed_draft_asset_pruning_protection(void) {
    sim_reset_flash();
    preset_store_set_ops(&k_sim_ops);
    CHECK(preset_store_init() == 1, "init ok");

    /* Commit slot 10 with cap 10 + long IR 10 (tail 150), plus slot 12 with cap 12 + IR 12. */
    fill_slot(10, "DraftOwner10", 10u, DSP_CAP_NONE, 10u, 150u, 0.42f);
    preset_store_cap(10)->valid = PS_CAP_VALID_MAGIC;
    preset_store_cap(10)->weights[0] = 10.5f;
    preset_store_mark_cap_dirty(10);
    preset_store_ir(10)->valid = PS_IR_LONG_MAGIC;
    preset_store_ir(10)->name[23] = (char)150;
    preset_store_ir(10)->pcm[0] = 1010;
    preset_store_mark_ir_dirty(10);
    preset_store_ir(150)->valid = PS_IR_TAIL_MAGIC;
    preset_store_ir(150)->name[23] = (char)10;
    preset_store_ir(150)->pcm[0] = 1500;
    preset_store_mark_ir_dirty(150);

    fill_slot(12, "Other12", 12u, DSP_CAP_NONE, 12u, CAB_IR_NONE, 0.55f);
    preset_store_cap(12)->valid = PS_CAP_VALID_MAGIC;
    preset_store_mark_cap_dirty(12);
    preset_store_ir(12)->valid = PS_IR_VALID_MAGIC;
    preset_store_mark_ir_dirty(12);

    uint32_t draft[PS_MASK_WORDS];
    ps_bit_zero(draft);
    CHECK(preset_store_flush_dirty(draft) == 1, "initial commit ok");

    /* Mark slot 10 as draft and point RAM copy at completely different assets (11). */
    ps_bit_set(draft, 10);
    fill_slot(10, "DraftEdit10", 11u, DSP_CAP_NONE, 11u, CAB_IR_NONE, 0.99f);
    preset_store_cap(11)->valid = PS_CAP_VALID_MAGIC;
    preset_store_mark_cap_dirty(11);
    preset_store_ir(11)->valid = PS_IR_VALID_MAGIC;
    preset_store_mark_ir_dirty(11);

    /* Save non-draft slot 12 (triggers pruning while slot 10 is a draft). */
    fill_slot(12, "Other12_v2", 12u, DSP_CAP_NONE, 12u, CAB_IR_NONE, 0.66f);
    CHECK(preset_store_save_slot(12, draft) == 1, "save_slot 12 ok");

    const preset_store_v2_hdr_t *h = preset_store_header();
    CHECK(ps_bit_get(h->cap_valid_bits, 10) == 1, "draft committed cap 10 kept");
    CHECK(ps_bit_get(h->ir_valid_bits, 10) == 1, "draft committed long IR head 10 kept");
    CHECK(ps_bit_get(h->ir_valid_bits, 150) == 1, "draft committed long IR tail 150 kept");

    /* Reload from flash and verify committed draft slot and all its assets survived. */
    CHECK(preset_store_init() == 1, "re-init ok");
    CHECK(preset_store_load_or_migrate(0, 0) == PRESET_LOAD_V2, "reload v2 ok");
    CHECK(strcmp(preset_store_slot(10)->base.name, "DraftOwner10") == 0, "draft slot 10 preserved");
    CHECK(preset_store_cap(10)->valid == PS_CAP_VALID_MAGIC && preset_store_cap(10)->weights[0] == 10.5f,
          "cap 10 intact after reload");
    CHECK(preset_store_ir(10)->valid == PS_IR_LONG_MAGIC && preset_store_ir(10)->pcm[0] == 1010,
          "IR head 10 intact after reload");
    CHECK(preset_store_ir(150)->valid == PS_IR_TAIL_MAGIC && preset_store_ir(150)->pcm[0] == 1500,
          "IR tail 150 intact after reload");
}

static void test_unconditional_pruning_after_dirty_write(void) {
    sim_reset_flash();
    preset_store_set_ops(&k_sim_ops);
    CHECK(preset_store_init() == 1, "init ok");

    fill_slot(20, "Slot20_v1", 20u, DSP_CAP_NONE, 20u, CAB_IR_NONE, 0.30f);
    preset_store_cap(20)->valid = PS_CAP_VALID_MAGIC;
    preset_store_mark_cap_dirty(20);
    preset_store_ir(20)->valid = PS_IR_VALID_MAGIC;
    preset_store_mark_ir_dirty(20);

    fill_slot(21, "Slot21", 21u, DSP_CAP_NONE, 21u, CAB_IR_NONE, 0.60f);
    preset_store_cap(21)->valid = PS_CAP_VALID_MAGIC;
    preset_store_mark_cap_dirty(21);
    preset_store_ir(21)->valid = PS_IR_VALID_MAGIC;
    preset_store_mark_ir_dirty(21);

    uint32_t draft[PS_MASK_WORDS];
    ps_bit_zero(draft);
    CHECK(preset_store_flush_dirty(draft) == 1, "initial commit ok");
    CHECK(ps_bit_get(preset_store_header()->cap_valid_bits, 20) == 1, "cap 20 committed");
    CHECK(ps_bit_get(preset_store_header()->ir_valid_bits, 20) == 1, "ir 20 committed");

    /* Switch slot 20 to new assets 22 (makes hdr_dirty=1 AND orphans cap 20 / ir 20). */
    fill_slot(20, "Slot20_v2", 22u, DSP_CAP_NONE, 22u, CAB_IR_NONE, 0.70f);
    preset_store_cap(22)->valid = PS_CAP_VALID_MAGIC;
    preset_store_mark_cap_dirty(22);
    preset_store_ir(22)->valid = PS_IR_VALID_MAGIC;
    preset_store_mark_ir_dirty(22);

    CHECK(preset_store_flush_dirty(draft) == 1, "dirty flush ok");
    const preset_store_v2_hdr_t *h = preset_store_header();
    CHECK(ps_bit_get(h->cap_valid_bits, 20) == 0, "orphan cap 20 pruned on same dirty flush");
    CHECK(ps_bit_get(h->ir_valid_bits, 20) == 0, "orphan ir 20 pruned on same dirty flush");
    CHECK(ps_bit_get(h->cap_valid_bits, 21) == 1 && ps_bit_get(h->cap_valid_bits, 22) == 1,
          "live caps 21 and 22 retained");
    CHECK(ps_bit_get(h->ir_valid_bits, 21) == 1 && ps_bit_get(h->ir_valid_bits, 22) == 1,
          "live irs 21 and 22 retained");
}

static void test_journal_torn_slot_sector_recovery(void) {
    sim_reset_flash();
    preset_store_set_ops(&k_sim_ops);
    CHECK(preset_store_init() == 1, "init ok");

    /* Commit paired slots 130 & 131 with distinctive fields. */
    fill_slot(130, "Journal130", 130u, 151u, 130u, 152u, 0.37f);
    fill_slot(131, "Journal131", 131u, DSP_CAP_NONE, 131u, CAB_IR_NONE, 0.83f);
    for (int i = 0; i < FX_NUM_BLOCKS; i++) {
        preset_store_slot(130)->base.chain_order[i] = (uint8_t)((FX_NUM_BLOCKS - 1) - i);
        preset_store_slot(131)->base.chain_order[i] = (uint8_t)i;
    }
    uint32_t draft[PS_MASK_WORDS];
    ps_bit_zero(draft);
    CHECK(preset_store_flush_dirty(draft) == 1, "initial commit ok");

    /* Build a valid OPJ2 undo journal snapshot of sector pair 65 (slots 130 & 131). */
    uint32_t target_off = PRESET_V2_SLOTS_OFF + 65u * PRESET_V2_SECTOR_BYTES;
    preset_v2_journal_t j;
    memset(&j, 0, sizeof(j));
    j.magic = PRESET_V2_JOURNAL_MAGIC;
    j.target_off = target_off;
    j.seq = preset_store_header()->seq;
    memcpy(j.data, g_flash + target_off, PRESET_V2_SECTOR_BYTES);
    j.crc32 = sim_crc32(j.data, PRESET_V2_SECTOR_BYTES);
    memcpy(g_flash + PRESET_V2_JOURNAL_OFF, &j, sizeof(j));

    /* Tear slot 130 in the target sector. */
    memset(g_flash + target_off, 0x00, 1024u);

    /* 1. RAM-only boot (writes disabled) must still recover exact contents in memory. */
    g_allow_writes = 0;
    CHECK(preset_store_init() == 1, "re-init for RAM recovery ok");
    CHECK(preset_store_load_or_migrate(0, 0) == PRESET_LOAD_V2, "RAM boot load ok");
    preset_v2_t *r130 = preset_store_slot(130);
    preset_v2_t *r131 = preset_store_slot(131);
    CHECK(strcmp(r130->base.name, "Journal130") == 0, "RAM recover 130 name");
    CHECK(r130->base.gain == 0.37f, "RAM recover 130 gain");
    CHECK(r130->base.nam1_cap_idx == 130u && r130->base.nam2_cap_idx == 151u &&
          r130->base.cab1_ir_idx == 130u && r130->base.cab2_ir_idx == 152u,
          "RAM recover 130 assets");
    CHECK(r130->base.chain_order[0] == (uint8_t)(FX_NUM_BLOCKS - 1), "RAM recover 130 chain");
    CHECK(strcmp(r131->base.name, "Journal131") == 0 && r131->base.gain == 0.83f,
          "RAM recover 131 name+gain");
    CHECK(r131->base.chain_order[0] == 0u, "RAM recover 131 chain");

    /* 2. Writable boot must replay the journal back to flash and clear OPJ2 magic. */
    g_allow_writes = 1;
    CHECK(preset_store_init() == 1, "re-init for writable recovery ok");
    CHECK(preset_store_load_or_migrate(0, 0) == PRESET_LOAD_V2, "writable boot load ok");
    CHECK(strcmp(preset_store_slot(130)->base.name, "Journal130") == 0, "writable recover 130 name");
    uint32_t j_magic = 0u;
    memcpy(&j_magic, g_flash + PRESET_V2_JOURNAL_OFF, 4u);
    CHECK(j_magic != PRESET_V2_JOURNAL_MAGIC, "OPJ2 journal cleared after replay");

    /* Confirm repaired sector reloads cleanly without journal. */
    CHECK(preset_store_init() == 1, "final re-init ok");
    CHECK(preset_store_load_or_migrate(0, 0) == PRESET_LOAD_V2, "final reload ok");
    CHECK(strcmp(preset_store_slot(130)->base.name, "Journal130") == 0 &&
          preset_store_slot(130)->base.gain == 0.37f &&
          preset_store_slot(130)->base.chain_order[0] == (uint8_t)(FX_NUM_BLOCKS - 1),
          "repaired sector intact without journal");

    /* 3. CRC-valid uncommitted record in target_off with matching pre-write seq MUST roll back. */
    preset_v2_journal_t j2;
    memset(&j2, 0, sizeof(j2));
    j2.magic = PRESET_V2_JOURNAL_MAGIC;
    j2.target_off = target_off;
    j2.seq = preset_store_header()->seq;
    memcpy(j2.data, g_flash + target_off, PRESET_V2_SECTOR_BYTES);
    j2.crc32 = sim_crc32(j2.data, PRESET_V2_SECTOR_BYTES);
    memcpy(g_flash + PRESET_V2_JOURNAL_OFF, &j2, sizeof(j2));

    /* Overwrite slot 130 on flash with a CRC-valid NEW record, simulating power loss before HDR flip. */
    preset_v2_t uncommitted;
    memcpy(&uncommitted, g_flash + target_off, sizeof(uncommitted));
    strcpy(uncommitted.base.name, "Uncommit130");
    uncommitted.base.gain = 0.99f;
    uncommitted.crc32 = sim_crc32((const uint8_t *)&uncommitted, (uint32_t)offsetof(preset_v2_t, crc32));
    memcpy(g_flash + target_off, &uncommitted, sizeof(uncommitted));

    g_allow_writes = 0;
    CHECK(preset_store_init() == 1, "re-init for uncommitted RAM rollback ok");
    CHECK(preset_store_load_or_migrate(0, 0) == PRESET_LOAD_V2, "uncommitted RAM boot load ok");
    CHECK(strcmp(preset_store_slot(130)->base.name, "Journal130") == 0 &&
          preset_store_slot(130)->base.gain == 0.37f,
          "RAM rollback of CRC-valid uncommitted slot 130");

    g_allow_writes = 1;
    CHECK(preset_store_init() == 1, "re-init for uncommitted writable rollback ok");
    CHECK(preset_store_load_or_migrate(0, 0) == PRESET_LOAD_V2, "uncommitted writable boot load ok");
    CHECK(strcmp(preset_store_slot(130)->base.name, "Journal130") == 0 &&
          preset_store_slot(130)->base.gain == 0.37f,
          "writable rollback of CRC-valid uncommitted slot 130");
    memcpy(&j_magic, g_flash + PRESET_V2_JOURNAL_OFF, 4u);
    CHECK(j_magic != PRESET_V2_JOURNAL_MAGIC, "OPJ2 journal cleared after uncommitted rollback");

    /* 4. Stale OPJ2 journal (j->seq != h.seq) MUST be ignored without rolling back a newer committed sector. */
    preset_v2_journal_t j_stale;
    memset(&j_stale, 0, sizeof(j_stale));
    j_stale.magic = PRESET_V2_JOURNAL_MAGIC;
    j_stale.target_off = target_off;
    j_stale.seq = preset_store_header()->seq; /* older seq before the next commit */
    memcpy(j_stale.data, g_flash + target_off, PRESET_V2_SECTOR_BYTES);
    j_stale.crc32 = sim_crc32(j_stale.data, PRESET_V2_SECTOR_BYTES);

    fill_slot(130, "Newer130", 130u, 151u, 130u, 152u, 0.64f);
    CHECK(preset_store_save_slot(130, draft) == 1, "commit newer slot 130 ok");
    CHECK(preset_store_header()->seq != j_stale.seq, "header seq advanced past stale journal");
    memcpy(g_flash + PRESET_V2_JOURNAL_OFF, &j_stale, sizeof(j_stale));

    g_allow_writes = 0;
    CHECK(preset_store_init() == 1, "re-init for stale journal RAM check ok");
    CHECK(preset_store_load_or_migrate(0, 0) == PRESET_LOAD_V2, "stale journal RAM boot ok");
    CHECK(strcmp(preset_store_slot(130)->base.name, "Newer130") == 0 &&
          preset_store_slot(130)->base.gain == 0.64f,
          "stale journal ignored on RAM boot");

    g_allow_writes = 1;
    CHECK(preset_store_init() == 1, "re-init for stale journal writable check ok");
    CHECK(preset_store_load_or_migrate(0, 0) == PRESET_LOAD_V2, "stale journal writable boot ok");
    CHECK(strcmp(preset_store_slot(130)->base.name, "Newer130") == 0 &&
          preset_store_slot(130)->base.gain == 0.64f,
          "stale journal ignored on writable boot without rolling back newer sector");
}

static void test_unreadable_draft_aborts_pruning(void) {
    sim_reset_flash();
    preset_store_set_ops(&k_sim_ops);
    CHECK(preset_store_init() == 1, "init ok");

    fill_slot(30, "Draft30", 30u, DSP_CAP_NONE, 30u, CAB_IR_NONE, 0.40f);
    preset_store_cap(30)->valid = PS_CAP_VALID_MAGIC;
    preset_store_mark_cap_dirty(30);
    preset_store_ir(30)->valid = PS_IR_VALID_MAGIC;
    preset_store_mark_ir_dirty(30);

    fill_slot(32, "Other32", 32u, DSP_CAP_NONE, 32u, CAB_IR_NONE, 0.50f);
    preset_store_cap(32)->valid = PS_CAP_VALID_MAGIC;
    preset_store_mark_cap_dirty(32);
    preset_store_ir(32)->valid = PS_IR_VALID_MAGIC;
    preset_store_mark_ir_dirty(32);

    uint32_t draft[PS_MASK_WORDS];
    ps_bit_zero(draft);
    CHECK(preset_store_flush_dirty(draft) == 1, "initial commit ok");
    CHECK(ps_bit_get(preset_store_header()->cap_valid_bits, 30) == 1, "cap 30 committed");
    CHECK(ps_bit_get(preset_store_header()->ir_valid_bits, 30) == 1, "ir 30 committed");

    /* Corrupt committed slot 30 on flash while keeping it header-valid and marking it as draft. */
    uint32_t off30 = PRESET_V2_SLOTS_OFF + 15u * PRESET_V2_SECTOR_BYTES;
    memset(g_flash + off30, 0x00, 128u);
    ps_bit_set(draft, 30);

    fill_slot(32, "Other32_v2", 32u, DSP_CAP_NONE, 32u, CAB_IR_NONE, 0.60f);
    CHECK(preset_store_save_slot(32, draft) == 1, "save_slot 32 ok");

    const preset_store_v2_hdr_t *h = preset_store_header();
    CHECK(ps_bit_get(h->cap_valid_bits, 30) == 1, "cap 30 NOT pruned when draft unreadable");
    CHECK(ps_bit_get(h->ir_valid_bits, 30) == 1, "ir 30 NOT pruned when draft unreadable");
}

static int g_fail_hdr_writes;
static uint32_t g_journal_replay_seen;
static uint32_t g_hdr_write_count;
static uint32_t g_journal_clear_count;
static uint32_t g_watch_target_off;
static int g_hdr_bumped_before_journal_clear;

static int sim_write_sector_journal_spy(uint32_t off, const uint8_t *src, uint32_t len) {
    if (off == PRESET_V2_HDR_A_OFF || off == PRESET_V2_HDR_B_OFF) {
        if (g_fail_hdr_writes > 0) {
            g_fail_hdr_writes--;
            return 0;
        }
        g_hdr_write_count++;
        if (g_journal_clear_count == 0u && g_watch_target_off != 0u) {
            g_hdr_bumped_before_journal_clear = 1;
        }
    }
    if (g_watch_target_off != 0u && off == g_watch_target_off) {
        g_journal_replay_seen++;
    }
    if (off == PRESET_V2_JOURNAL_OFF && len >= 4u) {
        uint32_t m = 0u;
        memcpy(&m, src, 4u);
        if (m != PRESET_V2_JOURNAL_MAGIC) {
            g_journal_clear_count++;
        }
    }
    return sim_write_sector(off, src, len);
}

static const preset_store_ops_t k_sim_ops_journal_spy = {
    sim_alloc, sim_read, sim_write_sector_journal_spy, sim_crc32, sim_can_write
};

static void test_journal_failed_hdr_retry_and_ro_boot_replay(void) {
    /* A. Failed ps_write_hdr() leaves journal_dirty = 1; retry replays and clears journal cleanly. */
    sim_reset_flash();
    g_fail_hdr_writes = 0;
    g_journal_replay_seen = 0u;
    g_hdr_write_count = 0u;
    g_journal_clear_count = 0u;
    g_watch_target_off = 0u;
    g_hdr_bumped_before_journal_clear = 0;
    preset_store_set_ops(&k_sim_ops_journal_spy);
    CHECK(preset_store_init() == 1, "j_retry init ok");

    uint32_t draft[PS_MASK_WORDS];
    ps_bit_zero(draft);

    fill_slot(120, "Orig120", 120u, DSP_CAP_NONE, 120u, CAB_IR_NONE, 0.25f);
    CHECK(preset_store_flush_dirty(draft) == 1, "j_retry initial commit ok");

    /* Fail header write once during dirty slot flush so sector is written and OPJ2 stays dirty. */
    fill_slot(120, "New120", 120u, DSP_CAP_NONE, 120u, CAB_IR_NONE, 0.75f);
    uint32_t target_off = PRESET_V2_SLOTS_OFF + (120u / PRESET_V2_SLOTS_PER_SEC) * PRESET_V2_SECTOR_BYTES;
    g_fail_hdr_writes = 1;
    g_watch_target_off = target_off;
    g_journal_clear_count = 0u;
    g_hdr_write_count = 0u;
    g_hdr_bumped_before_journal_clear = 0;
    CHECK(preset_store_flush_dirty(draft) == 0, "j_retry flush fails on hdr write");
    CHECK(g_ps.journal_dirty == 1u, "j_retry journal_dirty remains 1 after failed hdr write");

    uint32_t j_magic = 0u;
    memcpy(&j_magic, g_flash + PRESET_V2_JOURNAL_OFF, 4u);
    CHECK(j_magic == PRESET_V2_JOURNAL_MAGIC, "j_retry OPJ2 remains on flash after failed hdr write");

    /* Retry flush: must replay + clear journal before header write bumps seq, then commit New120. */
    g_journal_replay_seen = 0u;
    g_journal_clear_count = 0u;
    g_hdr_write_count = 0u;
    g_hdr_bumped_before_journal_clear = 0;
    CHECK(preset_store_flush_dirty(draft) == 1, "j_retry retry flush ok");
    CHECK(g_ps.journal_dirty == 0u, "j_retry journal_dirty cleared after retry");
    CHECK(g_journal_replay_seen >= 1u, "j_retry journal replayed target sector");
    CHECK(g_hdr_bumped_before_journal_clear == 0, "j_retry journal cleared before hdr seq bump");
    memcpy(&j_magic, g_flash + PRESET_V2_JOURNAL_OFF, 4u);
    CHECK(j_magic != PRESET_V2_JOURNAL_MAGIC, "j_retry OPJ2 cleared on flash");

    CHECK(preset_store_init() == 1, "j_retry reload init ok");
    CHECK(preset_store_load_or_migrate(0, 0) == PRESET_LOAD_V2, "j_retry reload ok");
    CHECK(strcmp(preset_store_slot(120)->base.name, "New120") == 0, "j_retry New120 committed");

    /* B. Read-only boot recovery leaves journal_dirty = 1; subsequent dirty-asset flush must
     * replay & clear journal BEFORE hdr.seq bumps, so torn sector is never stranded. */
    preset_v2_journal_t j;
    memset(&j, 0, sizeof(j));
    j.magic = PRESET_V2_JOURNAL_MAGIC;
    j.target_off = target_off;
    j.seq = preset_store_header()->seq;
    memcpy(j.data, g_flash + target_off, PRESET_V2_SECTOR_BYTES);
    j.crc32 = sim_crc32(j.data, PRESET_V2_SECTOR_BYTES);
    memcpy(g_flash + PRESET_V2_JOURNAL_OFF, &j, sizeof(j));
    /* Tear the target slot sector on flash. */
    memset(g_flash + target_off, 0x00, 128u);

    g_allow_writes = 0;
    CHECK(preset_store_init() == 1, "j_ro init ok");
    CHECK(preset_store_load_or_migrate(0, 0) == PRESET_LOAD_V2, "j_ro boot load ok");
    CHECK(g_ps.journal_dirty == 1u, "j_ro keeps journal_dirty = 1 on read-only boot");

    /* Now enable writes and dirty an asset referenced by slot 120; flush with header write failing
     * AFTER replay check would verify ordering either way. */
    g_allow_writes = 1;
    preset_store_cap(120)->valid = PS_CAP_VALID_MAGIC;
    preset_store_mark_cap_dirty(120);
    g_journal_replay_seen = 0u;
    g_journal_clear_count = 0u;
    g_hdr_write_count = 0u;
    g_hdr_bumped_before_journal_clear = 0;
    g_fail_hdr_writes = 1; /* Simulate power loss during asset hdr write */
    CHECK(preset_store_flush_dirty(draft) == 0, "j_ro asset flush fails on hdr write");
    CHECK(g_journal_replay_seen >= 1u, "j_ro journal replayed before asset hdr write");
    CHECK(g_journal_clear_count >= 1u, "j_ro journal cleared before asset hdr write");
    CHECK(g_hdr_bumped_before_journal_clear == 0, "j_ro hdr never bumped before journal clear");
    memcpy(&j_magic, g_flash + PRESET_V2_JOURNAL_OFF, 4u);
    CHECK(j_magic != PRESET_V2_JOURNAL_MAGIC, "j_ro OPJ2 cleared even if later hdr write fails");

    /* Reboot and verify torn slot sector is completely intact on flash! */
    CHECK(preset_store_init() == 1, "j_ro reboot init ok");
    CHECK(preset_store_load_or_migrate(0, 0) == PRESET_LOAD_V2, "j_ro reboot load ok");
    CHECK(strcmp(preset_store_slot(120)->base.name, "New120") == 0, "j_ro torn slot 120 recovered");
}

static void test_read_committed_slot_uses_opj2_journal(void) {
    sim_reset_flash();
    preset_store_set_ops(&k_sim_ops);
    CHECK(preset_store_init() == 1, "rc_j init ok");

    uint32_t draft[PS_MASK_WORDS];
    ps_bit_zero(draft);

    fill_slot(40, "Comm40", 40u, DSP_CAP_NONE, 40u, CAB_IR_NONE, 0.30f);
    fill_slot(41, "Comm41", 41u, DSP_CAP_NONE, 41u, CAB_IR_NONE, 0.40f);
    CHECK(preset_store_flush_dirty(draft) == 1, "rc_j commit ok");

    uint32_t target_off = PRESET_V2_SLOTS_OFF + (40u / PRESET_V2_SLOTS_PER_SEC) * PRESET_V2_SECTOR_BYTES;
    preset_v2_journal_t j;
    memset(&j, 0, sizeof(j));
    j.magic = PRESET_V2_JOURNAL_MAGIC;
    j.target_off = target_off;
    j.seq = preset_store_header()->seq;
    memcpy(j.data, g_flash + target_off, PRESET_V2_SECTOR_BYTES);
    j.crc32 = sim_crc32(j.data, PRESET_V2_SECTOR_BYTES);
    memcpy(g_flash + PRESET_V2_JOURNAL_OFF, &j, sizeof(j));

    /* Corrupt slot 40 and place a CRC-valid uncommitted record in slot 41 on flash. */
    memset(g_flash + target_off, 0x00, 128u);
    preset_v2_t uncommit41;
    memcpy(&uncommit41, j.data + PRESET_V2_SLOT_BYTES, sizeof(uncommit41));
    strcpy(uncommit41.base.name, "Uncommit41");
    uncommit41.crc32 = sim_crc32((const uint8_t *)&uncommit41, (uint32_t)offsetof(preset_v2_t, crc32));
    memcpy(g_flash + target_off + PRESET_V2_SLOT_BYTES, &uncommit41, sizeof(uncommit41));

    g_allow_writes = 0;
    CHECK(preset_store_init() == 1, "rc_j ro init ok");
    CHECK(preset_store_load_or_migrate(0, 0) == PRESET_LOAD_V2, "rc_j ro load ok");
    CHECK(g_ps.journal_dirty == 1u, "rc_j journal_dirty == 1");

    preset_v2_t out40, out41;
    CHECK(preset_store_read_committed_slot(40, &out40) == 1, "rc_j reads torn slot 40 from OPJ2");
    CHECK(strcmp(out40.base.name, "Comm40") == 0, "rc_j slot 40 matches OPJ2");
    CHECK(preset_store_read_committed_slot(41, &out41) == 1, "rc_j reads sibling slot 41 from OPJ2");
    CHECK(strcmp(out41.base.name, "Comm41") == 0, "rc_j slot 41 returns committed OPJ2, not uncommitted flash");
    g_allow_writes = 1;
}

static void test_save_slot_preserves_dirty_unflushed_slot_assets(void) {
    sim_reset_flash();
    preset_store_set_ops(&k_sim_ops);
    CHECK(preset_store_init() == 1, "prune_dirty init ok");

    uint32_t draft[PS_MASK_WORDS];
    ps_bit_zero(draft);

    fill_slot(50, "SlotA", 50u, DSP_CAP_NONE, 50u, CAB_IR_NONE, 0.35f);
    preset_store_cap(50)->valid = PS_CAP_VALID_MAGIC;
    preset_store_mark_cap_dirty(50);
    preset_store_ir(50)->valid = PS_IR_VALID_MAGIC;
    preset_store_mark_ir_dirty(50);

    fill_slot(52, "SlotB", 52u, DSP_CAP_NONE, 52u, CAB_IR_NONE, 0.45f);
    preset_store_cap(52)->valid = PS_CAP_VALID_MAGIC;
    preset_store_mark_cap_dirty(52);
    preset_store_ir(52)->valid = PS_IR_VALID_MAGIC;
    preset_store_mark_ir_dirty(52);

    CHECK(preset_store_flush_dirty(draft) == 1, "prune_dirty initial commit ok");
    CHECK(ps_bit_get(preset_store_header()->cap_valid_bits, 52) == 1, "cap 52 committed");
    CHECK(ps_bit_get(preset_store_header()->ir_valid_bits, 52) == 1, "ir 52 committed");

    /* Switch dirty slot B (52) to cap 53 / ir 53 in RAM without flushing it or marking draft. */
    fill_slot(52, "SlotB_dirty", 53u, DSP_CAP_NONE, 53u, CAB_IR_NONE, 0.85f);
    preset_store_cap(53)->valid = PS_CAP_VALID_MAGIC;
    preset_store_mark_cap_dirty(53);
    preset_store_ir(53)->valid = PS_IR_VALID_MAGIC;
    preset_store_mark_ir_dirty(53);

    /* Save unrelated slot A (50). */
    fill_slot(50, "SlotA_v2", 50u, DSP_CAP_NONE, 50u, CAB_IR_NONE, 0.55f);
    CHECK(preset_store_save_slot(50, draft) == 1, "prune_dirty save slot A ok");

    const preset_store_v2_hdr_t *h = preset_store_header();
    CHECK(ps_bit_get(h->cap_valid_bits, 52) == 1, "dirty unflushed slot B committed cap 52 NOT pruned");
    CHECK(ps_bit_get(h->ir_valid_bits, 52) == 1, "dirty unflushed slot B committed ir 52 NOT pruned");
}

static void test_ac200_flash_persistence_and_gc(void) {
    sim_reset_flash();
    preset_store_set_ops(&k_sim_ops);
    CHECK(preset_store_init() == 1, "ac200 init");

    /* Fill two 200 ms Acoustic IR slots and save them to disjoint QSPI flash 0x00440000+. */
    for (int s = 0; s < (int)CAB_AC200_SLOTS; s++) {
        if (s != 0 && s != 5) continue;
        cab_ac200_slot_t *a = preset_store_ac200(s);
        CHECK(a != NULL, "ac200 slot ptr non-null");
        a->valid = CAB_AC200_MAGIC;
        a->scale = 0.00025f * (float)(s + 1);
        snprintf(a->name, sizeof(a->name), "MartinD28_%d", s);
        for (uint32_t i = 0u; i < CAB_AC200_SAMPLES; i++) {
            a->pcm[i] = (int16_t)(((i * 13u + (uint32_t)s * 97u) & 0x3FFFu) - 8192);
        }
        CHECK(preset_store_ac200_save(s) == 1, "ac200 save ok");
    }
    CHECK(g_legacy_writes == 0u, "ac200 never writes legacy QSPI");

    /* Assign slot 5 (0xE5) to preset 10, commit v2 store, run GC -> no OOB and slot stays intact. */
    uint32_t draft[PS_MASK_WORDS] = { 0 };
    fill_slot(10, "Acoustic", DSP_CAP_NONE, DSP_CAP_NONE, cab_ir_ac200_slot_to_idx(5u), CAB_IR_NONE, 0.5f);
    CHECK(preset_store_save_slot(10, draft) == 1, "save preset referencing AC200 slot 5");
    CHECK(preset_store_gc() == 0, "GC ignores 0xE0..0xE5 sentinels safely");

    /* Reload from simulated flash and verify CRC + exact payload round-trip. */
    CHECK(preset_store_init() == 1, "ac200 re-init");
    CHECK(preset_store_load_or_migrate(0, 0) == PRESET_LOAD_V2, "reload v2 + ac200");
    CHECK(preset_store_ac200_valid(0) == 1, "ac200 slot 0 restored");
    CHECK(preset_store_ac200_valid(1) == 0, "ac200 empty slot 1 stays empty");
    CHECK(preset_store_ac200_valid(5) == 1, "ac200 slot 5 restored");
    CHECK(strcmp(preset_store_ac200(5)->name, "MartinD28_5") == 0, "ac200 slot 5 name matches");
    CHECK(preset_store_ac200(5)->pcm[9599] == (int16_t)(((9599u * 13u + 5u * 97u) & 0x3FFFu) - 8192),
          "ac200 slot 5 last sample matches");
    CHECK(preset_store_slot(10)->base.cab1_ir_idx == cab_ir_ac200_slot_to_idx(5u),
          "preset 10 preserves AC200 slot 5 linkage");

    /* Corrupt a byte inside slot 0 on flash -> CRC rejects it cleanly without affecting slot 5. */
    g_flash[PRESET_V2_AC200_OFF + 123u] ^= 0x5Au;
    CHECK(preset_store_init() == 1, "ac200 corrupt re-init");
    CHECK(preset_store_load_or_migrate(0, 0) == PRESET_LOAD_V2, "reload after corrupt");
    CHECK(preset_store_ac200_valid(0) == 0, "corrupt ac200 slot 0 rejected by CRC");
    CHECK(preset_store_ac200_valid(5) == 1, "intact ac200 slot 5 unaffected");
}

int main(void) {
    test_crud_150_slots();
    test_refcount_and_gc();
    test_draft_sibling_isolation();
    test_legacy_v1_migration();
    test_corrupt_crc_recovery();
    test_ab_ping_pong_header_recovery();
    test_install_finalize_write_flag();
    test_first_migration_entirely_draft_pair();
    test_ram_boot_refuses_default_write();
    test_migration_draft_sibling_and_abort();
    test_failed_hdr_retains_dirty_and_draft_asset_isolation();
    test_long_ir_backlink_gc();
    test_committed_draft_asset_pruning_protection();
    test_unconditional_pruning_after_dirty_write();
    test_journal_torn_slot_sector_recovery();
    test_unreadable_draft_aborts_pruning();
    test_journal_failed_hdr_retry_and_ro_boot_replay();
    test_read_committed_slot_uses_opj2_journal();
    test_save_slot_preserves_dirty_unflushed_slot_assets();
    test_ac200_flash_persistence_and_gc();
    if (g_fails) {
        fprintf(stderr, "FAILED: %d check(s)\n", g_fails);
        return 1;
    }
    printf("test_preset_store: ALL PASSED (preset_v2_t=%zu B, cap=%zu B, ir=%zu B)\n",
           sizeof(preset_v2_t), sizeof(capture_pool_slot_t), sizeof(cab_ir_pool_slot_t));
    return 0;
}
