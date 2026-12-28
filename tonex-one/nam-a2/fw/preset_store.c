/* Modular 150-slot / 160-capture / 160-IR SDRAM + QSPI v2 preset store (fw v1.4.0).
 * All code is COLD_TEXT (runs from SDRAM). Zero DTCM/OCRAM pool bloat.
 * Legacy v1 QSPI (0x00100000..0x0014FFFF) is read-only during migration and never erased. */

#include "preset_store.h"

#include <stddef.h>
#include <string.h>

#include "dyneq_store.h"
#include "eq_store.h"
#include "qspi_ro.h"
#include "sdram.h"

#define PS_SLOT_VALID_MAGIC 0x4E414D32u /* "NAM2" */
#define PS_CAP_VALID_MAGIC  0x43415032u /* "CAP2" */
#define PS_IR_VALID_MAGIC   0x49523130u /* "IR10" */
#define PS_IR_LONG_MAGIC    0x49523230u /* "IR20" */
#define PS_IR_TAIL_MAGIC    0x49523254u /* "IR2T" */

/* Legacy v1 pool-relative offsets inside the 212 KB OCRAM2 snapshot at 0x00110000. */
#define V1_OFF_SLOTS       0x00000u
#define V1_OFF_FX_TONE     0x00C40u
#define V1_OFF_EQ_CUT      0x00CC0u
#define V1_OFF_KNOB        0x00D00u
#define V1_OFF_EQ_EXT      0x00E00u
#define V1_OFF_CAP_POOL    0x01000u
#define V1_OFF_IR_POOL     0x29600u
#define V1_OFF_MTAP        0x33880u
#define V1_OFF_TEMPO       0x33B60u
#define V1_OFF_DYNEQ       0x33C60u
#define V1_OFF_NAM_CAL     0x33E80u
#define V1_OFF_EQ_CUT_EXT  0x33F20u
#define V1_OFF_REV_EXT     0x33FE0u

#define DQS1_MAGIC         0x31535144u /* "DQS1" */
#define EQS1_MAGIC         0x31535145u /* "EQS1" */
#define LEGACY_REC_BYTES   33u         /* 1 byte (slot<<4|block) + 32 wire bytes */
#define LEGACY_STORE_BYTES 8192u

typedef struct {
    uint32_t magic;
    uint16_t used;
    uint16_t count;
    uint32_t crc32;
} legacy_store_hdr_t;

typedef struct {
    preset_v2_t          *slots;
    capture_pool_slot_t  *caps;
    cab_ir_pool_slot_t   *irs;
    cab_ac200_slot_t     *ac200;   /* 6 x 200 ms Acoustic IR slots (~115 KB) */
    uint8_t              *sec_buf; /* 8192 B scratch for sector reads/writes */
    uint8_t              *j_buf;   /* 8192 B scratch for OPJ2 undo journal */
    preset_v2_t          *tmp_rec; /* 2048 B scratch for committed draft-slot reads */
    preset_v2_t          *v1_baseline; /* 16 x 2048 B snapshot of migrated v1 slots until first v2 commit */
    uint16_t              v1_baseline_mask;
    uint8_t               v1_migrated;
    uint8_t               hdr_on_flash;
    uint8_t               journal_dirty;
    preset_store_v2_hdr_t hdr;
    uint32_t              dirty_slots[PS_MASK_WORDS];
    uint32_t              dirty_caps[PS_MASK_WORDS];
    uint32_t              dirty_irs[PS_MASK_WORDS];
    uint8_t               ready;
    uint8_t               from_flash;
    uint8_t               boot_from_flash;
    uint8_t               install_finalize_write;
} preset_store_state_t;

static preset_store_state_t g_ps;
static preset_store_ops_t   g_ops;
static uint8_t              g_ops_set;

/* ---- default firmware IO backend ---- */

COLD_TEXT static int def_read(uint32_t flash_off, uint8_t *dst, uint32_t len) {
    if (g_ps.from_flash) {
        memcpy(dst, (const void *)(uintptr_t)(0x60000000u + flash_off), len);
        return 1;
    }
    return qspi_ro_read(flash_off, dst, len);
}

COLD_TEXT static int def_write_sector(uint32_t flash_off, const uint8_t *src, uint32_t len) {
    return qspi_write_sector_verified(flash_off, src, len);
}

COLD_TEXT static uint32_t def_crc32(const uint8_t *data, uint32_t len) {
    return qspi_crc32(data, len);
}

COLD_TEXT static int def_can_write(void) {
    return (g_ps.boot_from_flash || g_ps.install_finalize_write) && qspi_is_openrig_installed() == 1;
}

COLD_TEXT void preset_store_set_install_finalize(int on) {
    g_ps.install_finalize_write = on ? 1u : 0u;
}

COLD_TEXT static void ensure_ops(void) {
    if (g_ops_set) return;
    g_ops.alloc        = sdram_alloc;
    g_ops.read         = def_read;
    g_ops.write_sector = def_write_sector;
    g_ops.crc32        = def_crc32;
    g_ops.can_write    = def_can_write;
    g_ops_set          = 1u;
}

COLD_TEXT void preset_store_set_ops(const preset_store_ops_t *ops) {
    if (!ops) {
        g_ops_set = 0u;
        return;
    }
    g_ops     = *ops;
    g_ops_set = 1u;
}

/* ---- helpers ---- */

COLD_TEXT static int ps_valid_slot_idx(int slot) { return slot >= 0 && slot < DSP_NUM_SLOTS; }
COLD_TEXT static int ps_valid_cap_idx(int idx)   { return idx >= 0 && idx < DSP_CAP_POOL_SIZE; }
COLD_TEXT static int ps_valid_ir_idx(int idx)    { return idx >= 0 && idx < (int)CAB_IR_POOL_SIZE; }
COLD_TEXT static int ps_valid_ac200_idx(int idx) { return idx >= 0 && idx < (int)CAB_AC200_SLOTS; }

COLD_TEXT static uint32_t ps_ac200_crc(const cab_ac200_slot_t *a) {
    return g_ops.crc32((const uint8_t *)a, (uint32_t)offsetof(cab_ac200_slot_t, crc32));
}

COLD_TEXT static uint32_t ps_ac200_flash_off(int idx) {
    return PRESET_V2_AC200_OFF + (uint32_t)idx * PRESET_V2_AC200_STRIDE;
}

COLD_TEXT static uint32_t ps_hdr_crc(const preset_store_v2_hdr_t *h) {
    return g_ops.crc32((const uint8_t *)h, (uint32_t)offsetof(preset_store_v2_hdr_t, crc32));
}

COLD_TEXT static int ps_hdr_valid(const preset_store_v2_hdr_t *h) {
    if (h->magic != PRESET_V2_HDR_MAGIC) return 0;
    if (h->version != PRESET_V2_VERSION) return 0;
    if (h->num_slots != DSP_NUM_SLOTS) return 0;
    if (h->cap_pool_size != DSP_CAP_POOL_SIZE) return 0;
    if (h->ir_pool_size != CAB_IR_POOL_SIZE) return 0;
    return ps_hdr_crc(h) == h->crc32;
}

COLD_TEXT static uint32_t ps_rec_crc(const preset_v2_t *r) {
    return g_ops.crc32((const uint8_t *)r, (uint32_t)offsetof(preset_v2_t, crc32));
}

COLD_TEXT static int ps_rec_valid(const preset_v2_t *r) {
    if (r->magic != PRESET_V2_REC_MAGIC) return 0;
    if (r->format_ver != PRESET_V2_REC_VER) return 0;
    if (r->base.valid != PS_SLOT_VALID_MAGIC) return 0;
    return ps_rec_crc(r) == r->crc32;
}

COLD_TEXT static void ps_hdr_reset(void) {
    memset(&g_ps.hdr, 0, sizeof(g_ps.hdr));
    g_ps.hdr.magic         = PRESET_V2_HDR_MAGIC;
    g_ps.hdr.version       = PRESET_V2_VERSION;
    g_ps.hdr.num_slots     = DSP_NUM_SLOTS;
    g_ps.hdr.cap_pool_size = DSP_CAP_POOL_SIZE;
    g_ps.hdr.ir_pool_size  = (uint16_t)CAB_IR_POOL_SIZE;
}

COLD_TEXT static uint32_t ps_slot_flash_off(int slot) {
    uint32_t pair = (uint32_t)slot / PRESET_V2_SLOTS_PER_SEC;
    uint32_t half = (uint32_t)slot % PRESET_V2_SLOTS_PER_SEC;
    return PRESET_V2_SLOTS_OFF + pair * PRESET_V2_SECTOR_BYTES + half * PRESET_V2_SLOT_BYTES;
}

COLD_TEXT static uint32_t ps_cap_flash_off(int idx) {
    return PRESET_V2_CAPS_OFF + (uint32_t)idx * PRESET_V2_CAP_STRIDE;
}

COLD_TEXT static uint32_t ps_ir_flash_off(int idx) {
    return PRESET_V2_IRS_OFF + (uint32_t)idx * PRESET_V2_IR_STRIDE;
}

/* ---- lifecycle ---- */

COLD_TEXT int preset_store_init(void) {
    ensure_ops();
    if (!g_ps.ready) {
        preset_v2_t *slots = (preset_v2_t *)g_ops.alloc((size_t)DSP_NUM_SLOTS * sizeof(preset_v2_t));
        capture_pool_slot_t *caps = slots
            ? (capture_pool_slot_t *)g_ops.alloc((size_t)DSP_CAP_POOL_SIZE * sizeof(capture_pool_slot_t))
            : 0;
        cab_ir_pool_slot_t *irs = caps
            ? (cab_ir_pool_slot_t *)g_ops.alloc((size_t)CAB_IR_POOL_SIZE * sizeof(cab_ir_pool_slot_t))
            : 0;
        cab_ac200_slot_t *ac200 = irs
            ? (cab_ac200_slot_t *)g_ops.alloc((size_t)CAB_AC200_SLOTS * sizeof(cab_ac200_slot_t))
            : 0;
        uint8_t *sec_buf = ac200 ? (uint8_t *)g_ops.alloc(PRESET_V2_CAP_STRIDE) : 0;
        uint8_t *j_buf = sec_buf ? (uint8_t *)g_ops.alloc(PRESET_V2_JOURNAL_BYTES) : 0;
        preset_v2_t *tmp_rec = j_buf ? (preset_v2_t *)g_ops.alloc(sizeof(preset_v2_t)) : 0;
        preset_v2_t *v1_base = tmp_rec
            ? (preset_v2_t *)g_ops.alloc((size_t)PRESET_V1_NUM_SLOTS * sizeof(preset_v2_t))
            : 0;
        if (!v1_base) return 0;
        g_ps.slots       = slots;
        g_ps.caps        = caps;
        g_ps.irs         = irs;
        g_ps.ac200       = ac200;
        g_ps.sec_buf     = sec_buf;
        g_ps.j_buf       = j_buf;
        g_ps.tmp_rec     = tmp_rec;
        g_ps.v1_baseline = v1_base;
        g_ps.ready       = 1u;
    }
    memset(g_ps.slots, 0, (size_t)DSP_NUM_SLOTS * sizeof(preset_v2_t));
    memset(g_ps.caps, 0, (size_t)DSP_CAP_POOL_SIZE * sizeof(capture_pool_slot_t));
    memset(g_ps.irs, 0, (size_t)CAB_IR_POOL_SIZE * sizeof(cab_ir_pool_slot_t));
    memset(g_ps.ac200, 0, (size_t)CAB_AC200_SLOTS * sizeof(cab_ac200_slot_t));
    memset(g_ps.v1_baseline, 0, (size_t)PRESET_V1_NUM_SLOTS * sizeof(preset_v2_t));
    g_ps.v1_baseline_mask = 0u;
    g_ps.v1_migrated      = 0u;
    g_ps.hdr_on_flash     = 0u;
    g_ps.journal_dirty    = 0u;
    ps_bit_zero(g_ps.dirty_slots);
    ps_bit_zero(g_ps.dirty_caps);
    ps_bit_zero(g_ps.dirty_irs);
    ps_hdr_reset();
    return 1;
}

COLD_TEXT int preset_store_ready(void) { return g_ps.ready; }

COLD_TEXT preset_v2_t *preset_store_slot(int slot) {
    return (g_ps.ready && ps_valid_slot_idx(slot)) ? &g_ps.slots[slot] : 0;
}

COLD_TEXT capture_pool_slot_t *preset_store_cap(int idx) {
    return (g_ps.ready && ps_valid_cap_idx(idx)) ? &g_ps.caps[idx] : 0;
}

COLD_TEXT cab_ir_pool_slot_t *preset_store_ir(int idx) {
    return (g_ps.ready && ps_valid_ir_idx(idx)) ? &g_ps.irs[idx] : 0;
}

COLD_TEXT cab_ac200_slot_t *preset_store_ac200(int idx) {
    return (g_ps.ready && ps_valid_ac200_idx(idx)) ? &g_ps.ac200[idx] : 0;
}

COLD_TEXT int preset_store_ac200_valid(int idx) {
    return g_ps.ready && ps_valid_ac200_idx(idx) && g_ps.ac200[idx].valid == CAB_AC200_MAGIC;
}

COLD_TEXT int preset_store_ac200_save(int idx) {
    if (!g_ps.ready || !ps_valid_ac200_idx(idx)) return 0;
    cab_ac200_slot_t *a = &g_ps.ac200[idx];
    if (a->valid == CAB_AC200_MAGIC) {
        a->name[23] = '\0';
        a->crc32 = ps_ac200_crc(a);
    } else {
        memset(a, 0, sizeof(*a));
    }
    if (!g_ops.can_write()) return 0;
    const uint8_t *raw = (const uint8_t *)a;
    uint32_t base = ps_ac200_flash_off(idx);
    uint32_t rem  = (uint32_t)sizeof(cab_ac200_slot_t);
    for (uint32_t s = 0u; s < PRESET_V2_AC200_SECS; s++) {
        uint32_t off = s * PRESET_V2_SECTOR_BYTES;
        uint32_t chunk = (rem > off) ? (rem - off) : 0u;
        if (chunk > PRESET_V2_SECTOR_BYTES) chunk = PRESET_V2_SECTOR_BYTES;
        memset(g_ps.sec_buf, 0, PRESET_V2_SECTOR_BYTES);
        if (chunk > 0u) memcpy(g_ps.sec_buf, raw + off, chunk);
        if (!g_ops.write_sector(base + off, g_ps.sec_buf, PRESET_V2_SECTOR_BYTES)) return 0;
    }
    return 1;
}

COLD_TEXT static void ps_load_ac200_all(void) {
    memset(g_ps.ac200, 0, (size_t)CAB_AC200_SLOTS * sizeof(cab_ac200_slot_t));
    for (int i = 0; i < (int)CAB_AC200_SLOTS; i++) {
        cab_ac200_slot_t *a = &g_ps.ac200[i];
        if (!g_ops.read(ps_ac200_flash_off(i), (uint8_t *)a, (uint32_t)sizeof(cab_ac200_slot_t)) ||
            a->valid != CAB_AC200_MAGIC || ps_ac200_crc(a) != a->crc32) {
            memset(a, 0, sizeof(*a));
        } else {
            a->name[23] = '\0';
        }
    }
}

COLD_TEXT preset_v2_t *preset_store_slots_base(void) { return g_ps.ready ? g_ps.slots : 0; }
COLD_TEXT capture_pool_slot_t *preset_store_caps_base(void) { return g_ps.ready ? g_ps.caps : 0; }
COLD_TEXT cab_ir_pool_slot_t *preset_store_irs_base(void) { return g_ps.ready ? g_ps.irs : 0; }

COLD_TEXT void preset_store_mark_slot_dirty(int slot) {
    if (g_ps.ready && ps_valid_slot_idx(slot)) ps_bit_set(g_ps.dirty_slots, slot);
}

COLD_TEXT void preset_store_mark_cap_dirty(int idx) {
    if (g_ps.ready && ps_valid_cap_idx(idx)) ps_bit_set(g_ps.dirty_caps, idx);
}

COLD_TEXT void preset_store_mark_ir_dirty(int idx) {
    if (g_ps.ready && ps_valid_ir_idx(idx)) ps_bit_set(g_ps.dirty_irs, idx);
}

COLD_TEXT int preset_store_has_dirty(void) {
    return g_ps.ready && (ps_bit_any(g_ps.dirty_slots) ||
                          ps_bit_any(g_ps.dirty_caps) ||
                          ps_bit_any(g_ps.dirty_irs));
}

COLD_TEXT int preset_store_slot_valid(int slot) {
    if (!g_ps.ready || !ps_valid_slot_idx(slot)) return 0;
    return g_ps.slots[slot].base.valid == PS_SLOT_VALID_MAGIC;
}

COLD_TEXT void preset_store_valid_slot_bits(uint32_t out[PS_MASK_WORDS]) {
    ps_bit_zero(out);
    if (!g_ps.ready) return;
    for (int s = 0; s < DSP_NUM_SLOTS; s++) {
        if (g_ps.slots[s].base.valid == PS_SLOT_VALID_MAGIC) ps_bit_set(out, s);
    }
}

COLD_TEXT const preset_store_v2_hdr_t *preset_store_header(void) {
    return g_ps.ready ? &g_ps.hdr : 0;
}

/* ---- committed read ---- */

COLD_TEXT static int ps_journal_valid(const uint8_t *raw);

COLD_TEXT int preset_store_read_committed_slot(int slot, preset_v2_t *out) {
    if (!g_ps.ready || !out || !ps_valid_slot_idx(slot)) return 0;
    if (g_ps.hdr_on_flash) {
        uint8_t saved_ff = g_ps.from_flash;
        g_ps.from_flash = 0u; /* always read via flash reader for committed state */
        if (g_ps.journal_dirty) {
            if (g_ops.read(PRESET_V2_JOURNAL_OFF, g_ps.j_buf, PRESET_V2_JOURNAL_BYTES) &&
                ps_journal_valid(g_ps.j_buf)) {
                const preset_v2_journal_t *j = (const preset_v2_journal_t *)g_ps.j_buf;
                uint32_t slot_off = ps_slot_flash_off(slot);
                if (j->seq == g_ps.hdr.seq &&
                    slot_off >= j->target_off &&
                    slot_off < j->target_off + PRESET_V2_SECTOR_BYTES) {
                    const uint8_t *j_data = g_ps.j_buf + offsetof(preset_v2_journal_t, data);
                    memcpy(out, j_data + (slot_off - j->target_off), sizeof(*out));
                    g_ps.from_flash = saved_ff;
                    return ps_rec_valid(out);
                }
            }
        }
        int ok = g_ops.read(ps_slot_flash_off(slot), (uint8_t *)out, sizeof(*out));
        g_ps.from_flash = saved_ff;
        if (ok && ps_rec_valid(out)) return 1;
        /* Fall back to migrated v1 baseline only if this slot has not been committed to v2 yet. */
        if (g_ps.v1_migrated && slot < (int)PRESET_V1_NUM_SLOTS &&
            ((g_ps.v1_baseline_mask >> slot) & 1u) != 0u) {
            memcpy(out, &g_ps.v1_baseline[slot], sizeof(*out));
            return 1;
        }
        return 0;
    }
    if (g_ps.v1_migrated && slot < (int)PRESET_V1_NUM_SLOTS &&
        ((g_ps.v1_baseline_mask >> slot) & 1u) != 0u) {
        memcpy(out, &g_ps.v1_baseline[slot], sizeof(*out));
        return 1;
    }
    return 0;
}

COLD_TEXT int preset_store_cap_in_committed(int idx, int exclude_slot) {
    (void)exclude_slot;
    if (!g_ps.ready || !ps_valid_cap_idx(idx)) return 0;
    return ps_bit_get(g_ps.hdr.cap_valid_bits, idx);
}

COLD_TEXT int preset_store_ir_in_committed(int idx, int exclude_slot) {
    (void)exclude_slot;
    if (!g_ps.ready || !ps_valid_ir_idx(idx)) return 0;
    return ps_bit_get(g_ps.hdr.ir_valid_bits, idx);
}

COLD_TEXT static uint8_t ps_remap_v1_cap(uint8_t idx) {
    if (idx >= PRESET_V1_NUM_SLOTS && idx < PRESET_V1_CAP_POOL_SIZE) {
        return (uint8_t)(DSP_NUM_SLOTS + (idx - PRESET_V1_NUM_SLOTS));
    }
    return idx;
}

COLD_TEXT static uint8_t ps_remap_v1_ir(uint8_t idx) {
    if (idx >= PRESET_V1_NUM_SLOTS && idx < PRESET_V1_IR_POOL_SIZE) {
        return (uint8_t)(DSP_NUM_SLOTS + (idx - PRESET_V1_NUM_SLOTS));
    }
    return idx;
}

/* ---- load v2 / migrate v1 ---- */

COLD_TEXT static int ps_read_legacy_store(uint32_t off, uint32_t magic, uint8_t *buf) {
    if (!g_ops.read(off, buf, LEGACY_STORE_BYTES)) return 0;
    legacy_store_hdr_t h;
    memcpy(&h, buf, sizeof(h));
    if (h.magic != magic || h.used > LEGACY_STORE_BYTES - sizeof(h) || h.used != h.count * LEGACY_REC_BYTES) {
        return 0;
    }
    /* Match dqs_crc / eqs_crc: hash {used, count} (4 B) followed by records (skipping crc32 field). */
    memcpy(buf + sizeof(h) - 4u, buf + offsetof(legacy_store_hdr_t, used), 4u);
    uint32_t crc = g_ops.crc32(buf + sizeof(h) - 4u, 4u + h.used);
    if (crc != h.crc32) return 0;
    return (int)h.used;
}

COLD_TEXT static int ps_migrate_v1(void) {
    /* Read the 212 KB legacy pool one table at a time using g_ps.sec_buf (zero extra SDRAM). */
    for (unsigned s = 0u; s < PRESET_V1_NUM_SLOTS; s++) {
        preset_v2_t *dst = &g_ps.slots[s];
        memset(dst, 0, sizeof(*dst));
        dst->magic      = PRESET_V2_REC_MAGIC;
        dst->format_ver = PRESET_V2_REC_VER;
        dst->flags      = 0u; /* preserve exact legacy behavior */
    }

    if (!g_ops.read(PRESET_V1_POOL_OFF + V1_OFF_SLOTS, g_ps.sec_buf,
                    PRESET_V1_NUM_SLOTS * (uint32_t)sizeof(preset_slot_t))) {
        return PRESET_LOAD_NONE;
    }
    for (unsigned s = 0u; s < PRESET_V1_NUM_SLOTS; s++) {
        memcpy(&g_ps.slots[s].base, g_ps.sec_buf + s * sizeof(preset_slot_t), sizeof(preset_slot_t));
    }

    /* Per-slot side tables (if a read fails, leave zeroed). */
    if (g_ops.read(PRESET_V1_POOL_OFF + V1_OFF_FX_TONE, g_ps.sec_buf,
                   PRESET_V1_NUM_SLOTS * (uint32_t)sizeof(fx_tone_cfg_t))) {
        for (unsigned s = 0u; s < PRESET_V1_NUM_SLOTS; s++) {
            memcpy(&g_ps.slots[s].fx_tone, g_ps.sec_buf + s * sizeof(fx_tone_cfg_t), sizeof(fx_tone_cfg_t));
        }
    }
    if (g_ops.read(PRESET_V1_POOL_OFF + V1_OFF_EQ_CUT, g_ps.sec_buf,
                   PRESET_V1_NUM_SLOTS * (uint32_t)sizeof(eq_cut_cfg_t))) {
        for (unsigned s = 0u; s < PRESET_V1_NUM_SLOTS; s++) {
            memcpy(&g_ps.slots[s].eq_cut, g_ps.sec_buf + s * sizeof(eq_cut_cfg_t), sizeof(eq_cut_cfg_t));
        }
    }
    if (g_ops.read(PRESET_V1_POOL_OFF + V1_OFF_KNOB, g_ps.sec_buf,
                   PRESET_V1_NUM_SLOTS * (uint32_t)sizeof(knob_map_t))) {
        for (unsigned s = 0u; s < PRESET_V1_NUM_SLOTS; s++) {
            memcpy(&g_ps.slots[s].knobs, g_ps.sec_buf + s * sizeof(knob_map_t), sizeof(knob_map_t));
        }
    }
    if (g_ops.read(PRESET_V1_POOL_OFF + V1_OFF_EQ_EXT, g_ps.sec_buf,
                   PRESET_V1_NUM_SLOTS * (uint32_t)sizeof(eq_ext_cfg_t))) {
        for (unsigned s = 0u; s < PRESET_V1_NUM_SLOTS; s++) {
            memcpy(&g_ps.slots[s].eq_ext, g_ps.sec_buf + s * sizeof(eq_ext_cfg_t), sizeof(eq_ext_cfg_t));
        }
    }
    if (g_ops.read(PRESET_V1_POOL_OFF + V1_OFF_MTAP, g_ps.sec_buf,
                   PRESET_V1_NUM_SLOTS * (uint32_t)sizeof(mtap_cfg_t))) {
        for (unsigned s = 0u; s < PRESET_V1_NUM_SLOTS; s++) {
            memcpy(&g_ps.slots[s].mtap, g_ps.sec_buf + s * sizeof(mtap_cfg_t), sizeof(mtap_cfg_t));
        }
    }
    if (g_ops.read(PRESET_V1_POOL_OFF + V1_OFF_TEMPO, g_ps.sec_buf,
                   PRESET_V1_NUM_SLOTS * (uint32_t)sizeof(tempo_cfg_t))) {
        for (unsigned s = 0u; s < PRESET_V1_NUM_SLOTS; s++) {
            memcpy(&g_ps.slots[s].tempo, g_ps.sec_buf + s * sizeof(tempo_cfg_t), sizeof(tempo_cfg_t));
        }
    }
    if (g_ops.read(PRESET_V1_POOL_OFF + V1_OFF_DYNEQ, g_ps.sec_buf,
                   PRESET_V1_NUM_SLOTS * (uint32_t)sizeof(dyneq_cfg_t))) {
        for (unsigned s = 0u; s < PRESET_V1_NUM_SLOTS; s++) {
            memcpy(&g_ps.slots[s].dyneq, g_ps.sec_buf + s * sizeof(dyneq_cfg_t), sizeof(dyneq_cfg_t));
        }
    }
    if (g_ops.read(PRESET_V1_POOL_OFF + V1_OFF_NAM_CAL, g_ps.sec_buf,
                   PRESET_V1_NUM_SLOTS * (uint32_t)sizeof(nam_cal_cfg_t))) {
        for (unsigned s = 0u; s < PRESET_V1_NUM_SLOTS; s++) {
            memcpy(&g_ps.slots[s].nam_cal, g_ps.sec_buf + s * sizeof(nam_cal_cfg_t), sizeof(nam_cal_cfg_t));
        }
    }
    if (g_ops.read(PRESET_V1_POOL_OFF + V1_OFF_EQ_CUT_EXT, g_ps.sec_buf,
                   PRESET_V1_NUM_SLOTS * (uint32_t)sizeof(eq_cut_ext_t))) {
        for (unsigned s = 0u; s < PRESET_V1_NUM_SLOTS; s++) {
            memcpy(&g_ps.slots[s].eq_cut_ext, g_ps.sec_buf + s * sizeof(eq_cut_ext_t), sizeof(eq_cut_ext_t));
        }
    }
    if (g_ops.read(PRESET_V1_POOL_OFF + V1_OFF_REV_EXT, g_ps.sec_buf, PRESET_V1_NUM_SLOTS)) {
        for (unsigned s = 0u; s < PRESET_V1_NUM_SLOTS; s++) {
            g_ps.slots[s].rev_ext = g_ps.sec_buf[s];
        }
    }

    /* Captures 0..21: legacy secondary captures 16..21 remap to v2 pool 150..155
     * so they never collide with primary slot 16..21 captures. */
    for (unsigned c = 0u; c < PRESET_V1_CAP_POOL_SIZE; c++) {
        uint8_t dst_c = ps_remap_v1_cap((uint8_t)c);
        uint32_t v1_off = PRESET_V1_POOL_OFF + V1_OFF_CAP_POOL + c * (uint32_t)sizeof(capture_pool_slot_t);
        if (!g_ops.read(v1_off, (uint8_t *)&g_ps.caps[dst_c], (uint32_t)sizeof(capture_pool_slot_t))) {
            memset(&g_ps.caps[dst_c], 0, sizeof(capture_pool_slot_t));
        }
        if (dst_c != c) memset(&g_ps.caps[c], 0, sizeof(capture_pool_slot_t));
    }
    /* IRs 0..19: legacy secondary IRs 16..19 remap to v2 pool 150..153
     * so they never collide with primary slot 16..19 IRs. */
    for (unsigned ir = 0u; ir < PRESET_V1_IR_POOL_SIZE; ir++) {
        uint8_t dst_ir = ps_remap_v1_ir((uint8_t)ir);
        uint32_t v1_off = PRESET_V1_POOL_OFF + V1_OFF_IR_POOL + ir * (uint32_t)sizeof(cab_ir_pool_slot_t);
        if (!g_ops.read(v1_off, (uint8_t *)&g_ps.irs[dst_ir], (uint32_t)sizeof(cab_ir_pool_slot_t))) {
            memset(&g_ps.irs[dst_ir], 0, sizeof(cab_ir_pool_slot_t));
        }
        if (dst_ir != ir) memset(&g_ps.irs[ir], 0, sizeof(cab_ir_pool_slot_t));
    }
    /* Update long-IR head/tail backlinks (name[23]) for remapped IR indices. */
    for (unsigned ir = 0u; ir < (unsigned)CAB_IR_POOL_SIZE; ir++) {
        uint32_t m = g_ps.irs[ir].valid;
        if (m == PS_IR_LONG_MAGIC || m == PS_IR_TAIL_MAGIC) {
            uint8_t peer = (uint8_t)g_ps.irs[ir].name[23];
            g_ps.irs[ir].name[23] = (char)ps_remap_v1_ir(peer);
        }
    }
    /* Remap migrated slot asset indices to match moved secondary pools. */
    for (unsigned s = 0u; s < PRESET_V1_NUM_SLOTS; s++) {
        g_ps.slots[s].base.nam1_cap_idx = ps_remap_v1_cap(g_ps.slots[s].base.nam1_cap_idx);
        g_ps.slots[s].base.nam2_cap_idx = ps_remap_v1_cap(g_ps.slots[s].base.nam2_cap_idx);
        g_ps.slots[s].base.cab1_ir_idx  = ps_remap_v1_ir(g_ps.slots[s].base.cab1_ir_idx);
        g_ps.slots[s].base.cab2_ir_idx  = ps_remap_v1_ir(g_ps.slots[s].base.cab2_ir_idx);
    }

    /* Legacy per-block Dynamic EQ store (DQS1 at 0x00102000). */
    int dqs_used = ps_read_legacy_store(PRESET_V1_DQS_OFF, DQS1_MAGIC, g_ps.sec_buf);
    if (dqs_used > 0) {
        const uint8_t *recs = g_ps.sec_buf + sizeof(legacy_store_hdr_t);
        for (int off = 0; off < dqs_used; off += (int)LEGACY_REC_BYTES) {
            uint8_t s = recs[off] >> 4;
            uint8_t b = recs[off] & 0x0Fu;
            if (s < PRESET_V1_NUM_SLOTS && b < FX_ASSIGNABLE_SLOTS) {
                dyneq_from_wire(&g_ps.slots[s].blk_dyneq[b], &recs[off + 1]);
                g_ps.slots[s].blk_dyneq_mask |= (uint16_t)(1u << b);
            }
        }
    }

    /* Legacy per-block Multiband EQ store (EQS1 at 0x00104000). */
    int eqs_used = ps_read_legacy_store(PRESET_V1_EQS_OFF, EQS1_MAGIC, g_ps.sec_buf);
    if (eqs_used > 0) {
        const uint8_t *recs = g_ps.sec_buf + sizeof(legacy_store_hdr_t);
        for (int off = 0; off < eqs_used; off += (int)LEGACY_REC_BYTES) {
            uint8_t s = recs[off] >> 4;
            uint8_t b = recs[off] & 0x0Fu;
            if (s < PRESET_V1_NUM_SLOTS && b < FX_ASSIGNABLE_SLOTS) {
                eq_from_wire(&g_ps.slots[s].blk_eq[b], &recs[off + 1]);
                g_ps.slots[s].blk_eq_mask |= (uint16_t)(1u << b);
            }
        }
    }

    /* Compute initial header bitmasks and mark migrated records dirty for the next allowed save. */
    ps_hdr_reset();
    memset(g_ps.v1_baseline, 0, (size_t)PRESET_V1_NUM_SLOTS * sizeof(preset_v2_t));
    g_ps.v1_baseline_mask = 0u;
    int any_valid = 0;
    for (unsigned s = 0u; s < PRESET_V1_NUM_SLOTS; s++) {
        if (g_ps.slots[s].base.valid == PS_SLOT_VALID_MAGIC) {
            g_ps.slots[s].crc32 = ps_rec_crc(&g_ps.slots[s]);
            memcpy(&g_ps.v1_baseline[s], &g_ps.slots[s], sizeof(preset_v2_t));
            g_ps.v1_baseline_mask |= (uint16_t)(1u << s);
            ps_bit_set(g_ps.hdr.slot_valid_bits, (int)s);
            ps_bit_set(g_ps.dirty_slots, (int)s);
            any_valid = 1;
        }
    }
    for (unsigned c = 0u; c < (unsigned)DSP_CAP_POOL_SIZE; c++) {
        if (g_ps.caps[c].valid == PS_CAP_VALID_MAGIC) {
            ps_bit_set(g_ps.hdr.cap_valid_bits, (int)c);
            ps_bit_set(g_ps.dirty_caps, (int)c);
        }
    }
    for (unsigned ir = 0u; ir < (unsigned)CAB_IR_POOL_SIZE; ir++) {
        uint32_t m = g_ps.irs[ir].valid;
        if (m == PS_IR_VALID_MAGIC || m == PS_IR_LONG_MAGIC || m == PS_IR_TAIL_MAGIC) {
            ps_bit_set(g_ps.hdr.ir_valid_bits, (int)ir);
            ps_bit_set(g_ps.dirty_irs, (int)ir);
        }
    }
    g_ps.v1_migrated  = any_valid ? 1u : 0u;
    g_ps.hdr_on_flash = 0u;
    g_ps.hdr.crc32 = ps_hdr_crc(&g_ps.hdr);
    return any_valid ? PRESET_LOAD_MIGRATED_V1 : PRESET_LOAD_NONE;
}

COLD_TEXT static int ps_read_best_hdr(preset_store_v2_hdr_t *out) {
    preset_store_v2_hdr_t ha, hb;
    int ok_a = g_ops.read(PRESET_V2_HDR_A_OFF, (uint8_t *)&ha, (uint32_t)sizeof(ha)) && ps_hdr_valid(&ha);
    int ok_b = g_ops.read(PRESET_V2_HDR_B_OFF, (uint8_t *)&hb, (uint32_t)sizeof(hb)) && ps_hdr_valid(&hb);
    if (ok_a && ok_b) {
        /* Unsigned wrap-safe comparison: pick newer sequence number. */
        if ((int32_t)(hb.seq - ha.seq) > 0) *out = hb;
        else                                *out = ha;
        return 1;
    }
    if (ok_a) { *out = ha; return 1; }
    if (ok_b) { *out = hb; return 1; }
    return 0;
}

COLD_TEXT int preset_store_flash_valid(void) {
    ensure_ops();
    preset_store_v2_hdr_t h;
    uint8_t saved_ff = g_ps.from_flash;
    g_ps.from_flash = 0u;
    int ok = ps_read_best_hdr(&h);
    g_ps.from_flash = saved_ff;
    return ok;
}

COLD_TEXT static int ps_journal_valid(const uint8_t *raw) {
    preset_v2_journal_t j_hdr;
    memcpy(&j_hdr, raw, offsetof(preset_v2_journal_t, data));
    if (j_hdr.magic != PRESET_V2_JOURNAL_MAGIC) return 0;
    if (j_hdr.target_off < PRESET_V2_SLOTS_OFF || j_hdr.target_off >= PRESET_V2_JOURNAL_OFF) return 0;
    if ((j_hdr.target_off & (PRESET_V2_SECTOR_BYTES - 1u)) != 0u) return 0;
    const uint8_t *data = raw + offsetof(preset_v2_journal_t, data);
    return g_ops.crc32(data, PRESET_V2_SECTOR_BYTES) == j_hdr.crc32;
}

COLD_TEXT static int ps_journal_clear(void) {
    memset(g_ps.j_buf, 0, PRESET_V2_SECTOR_BYTES);
    int ok = g_ops.write_sector(PRESET_V2_JOURNAL_OFF, g_ps.j_buf, PRESET_V2_SECTOR_BYTES) != 0;
    if (ok) g_ps.journal_dirty = 0u;
    return ok;
}

COLD_TEXT static int ps_journal_replay_if_dirty(void) {
    if (!g_ps.hdr_on_flash || !g_ps.journal_dirty) return 1;
    uint8_t saved_ff = g_ps.from_flash;
    g_ps.from_flash = 0u;
    int j_read_ok = g_ops.read(PRESET_V2_JOURNAL_OFF, g_ps.j_buf, PRESET_V2_JOURNAL_BYTES);
    g_ps.from_flash = saved_ff;
    if (!j_read_ok) return 0;

    if (ps_journal_valid(g_ps.j_buf)) {
        const preset_v2_journal_t *cur = (const preset_v2_journal_t *)g_ps.j_buf;
        if (cur->seq == g_ps.hdr.seq) {
            if (!g_ops.write_sector(cur->target_off, cur->data, PRESET_V2_SECTOR_BYTES)) {
                return 0;
            }
            if (!ps_journal_clear()) {
                return 0;
            }
            return 1;
        }
    }
    if (g_ops.can_write()) {
        (void)ps_journal_clear();
    }
    g_ps.journal_dirty = 0u;
    return 1;
}

COLD_TEXT static int ps_journal_write(uint32_t target_off) {
    if (!g_ps.hdr_on_flash) return 1;
    if (target_off < PRESET_V2_SLOTS_OFF || target_off >= PRESET_V2_JOURNAL_OFF ||
        (target_off & (PRESET_V2_SECTOR_BYTES - 1u)) != 0u) {
        return 0;
    }
    if (g_ps.journal_dirty) {
        uint8_t saved_ff = g_ps.from_flash;
        g_ps.from_flash = 0u;
        int j_read_ok = g_ops.read(PRESET_V2_JOURNAL_OFF, g_ps.j_buf, PRESET_V2_JOURNAL_BYTES);
        g_ps.from_flash = saved_ff;
        if (j_read_ok && ps_journal_valid(g_ps.j_buf)) {
            const preset_v2_journal_t *cur = (const preset_v2_journal_t *)g_ps.j_buf;
            if (cur->seq == g_ps.hdr.seq) {
                if (cur->target_off == target_off) {
                    /* Preserve the existing uncommitted pre-write snapshot across retries. */
                    return 1;
                }
                /* Replay and clear the pending journal for the other sector before overwriting it. */
                if (!g_ops.write_sector(cur->target_off, cur->data, PRESET_V2_SECTOR_BYTES)) {
                    return 0;
                }
                if (!ps_journal_clear()) {
                    return 0;
                }
            }
        }
    }
    memset(g_ps.j_buf, 0, PRESET_V2_JOURNAL_BYTES);
    uint8_t saved_ff = g_ps.from_flash;
    g_ps.from_flash = 0u;
    int read_ok = g_ops.read(target_off, g_ps.j_buf + offsetof(preset_v2_journal_t, data),
                             PRESET_V2_SECTOR_BYTES);
    g_ps.from_flash = saved_ff;
    if (!read_ok) return 0;

    preset_v2_journal_t *j = (preset_v2_journal_t *)g_ps.j_buf;
    j->magic      = PRESET_V2_JOURNAL_MAGIC;
    j->target_off = target_off;
    j->seq        = g_ps.hdr.seq;
    j->crc32      = g_ops.crc32(j->data, PRESET_V2_SECTOR_BYTES);

    /* Write sector 1 (tail of data[]) BEFORE sector 0 (magic/header) so a torn journal
     * write never leaves a valid OPJ2 magic pointing at stale tail bytes. */
    if (!g_ops.write_sector(PRESET_V2_JOURNAL_OFF + PRESET_V2_SECTOR_BYTES,
                            g_ps.j_buf + PRESET_V2_SECTOR_BYTES,
                            PRESET_V2_SECTOR_BYTES)) {
        return 0;
    }
    if (!g_ops.write_sector(PRESET_V2_JOURNAL_OFF, g_ps.j_buf, PRESET_V2_SECTOR_BYTES)) {
        return 0;
    }
    g_ps.journal_dirty = 1u;
    return 1;
}

COLD_TEXT int preset_store_load_or_migrate(int from_flash, int legacy_ok) {
    if (!g_ps.ready) return PRESET_LOAD_NONE;
    g_ps.from_flash      = from_flash ? 1u : 0u;
    g_ps.boot_from_flash = from_flash ? 1u : 0u;
    memset(g_ps.slots, 0, (size_t)DSP_NUM_SLOTS * sizeof(preset_v2_t));
    memset(g_ps.caps, 0, (size_t)DSP_CAP_POOL_SIZE * sizeof(capture_pool_slot_t));
    memset(g_ps.irs, 0, (size_t)CAB_IR_POOL_SIZE * sizeof(cab_ir_pool_slot_t));
    ps_load_ac200_all();
    memset(g_ps.v1_baseline, 0, (size_t)PRESET_V1_NUM_SLOTS * sizeof(preset_v2_t));
    g_ps.v1_baseline_mask = 0u;
    g_ps.v1_migrated      = 0u;
    g_ps.hdr_on_flash     = 0u;
    g_ps.journal_dirty    = 0u;
    ps_bit_zero(g_ps.dirty_slots);
    ps_bit_zero(g_ps.dirty_caps);
    ps_bit_zero(g_ps.dirty_irs);

    preset_store_v2_hdr_t h;
    if (ps_read_best_hdr(&h)) {
        g_ps.hdr = h;
        g_ps.hdr_on_flash = 1u;

        /* Inspect OPJ2 undo journal before loading slots so torn or uncommitted slot-sector writes recover cleanly. */
        int j_recover = 0;
        int j_pair = -1;
        int j_clear_ok = 1;
        if (g_ops.read(PRESET_V2_JOURNAL_OFF, g_ps.j_buf, PRESET_V2_JOURNAL_BYTES) &&
            ps_journal_valid(g_ps.j_buf)) {
            const preset_v2_journal_t *j = (const preset_v2_journal_t *)g_ps.j_buf;
            j_pair = (int)((j->target_off - PRESET_V2_SLOTS_OFF) / PRESET_V2_SECTOR_BYTES);
            /* Replay OPJ2 ONLY when its pre-write seq exactly matches the committed header seq.
             * A stale journal (j->seq != h.seq) must never roll back a newer committed sector. */
            if (j->seq == h.seq) {
                j_recover = 1;
                if (g_ops.can_write()) {
                    j_clear_ok = g_ops.write_sector(j->target_off, j->data, PRESET_V2_SECTOR_BYTES) != 0;
                }
            } else {
                j_pair = -1;
            }
        }

        const uint8_t *j_data = g_ps.j_buf + offsetof(preset_v2_journal_t, data);
        for (int s = 0; s < DSP_NUM_SLOTS; s++) {
            if (!ps_bit_get(h.slot_valid_bits, s)) continue;
            int pair = s / (int)PRESET_V2_SLOTS_PER_SEC;
            int half = s % (int)PRESET_V2_SLOTS_PER_SEC;
            if (j_recover && pair == j_pair) {
                memcpy(&g_ps.slots[s], j_data + (uint32_t)half * PRESET_V2_SLOT_BYTES, sizeof(preset_v2_t));
                if (ps_rec_valid(&g_ps.slots[s])) continue;
            }
            if (!g_ops.read(ps_slot_flash_off(s), (uint8_t *)&g_ps.slots[s], sizeof(preset_v2_t)) ||
                !ps_rec_valid(&g_ps.slots[s])) {
                memset(&g_ps.slots[s], 0, sizeof(preset_v2_t));
                ps_bit_clr(g_ps.hdr.slot_valid_bits, s);
            }
        }
        /* Clear the OPJ2 journal only after slots have been loaded from j_data and replay succeeded. */
        if (j_recover) {
            if (!j_clear_ok || !g_ops.can_write() || !ps_journal_clear()) {
                g_ps.journal_dirty = 1u;
            }
        }
        for (int c = 0; c < DSP_CAP_POOL_SIZE; c++) {
            if (!ps_bit_get(h.cap_valid_bits, c)) continue;
            uint32_t len = (uint32_t)sizeof(capture_pool_slot_t) + 4u;
            if (!g_ops.read(ps_cap_flash_off(c), g_ps.sec_buf, len)) {
                ps_bit_clr(g_ps.hdr.cap_valid_bits, c);
                continue;
            }
            uint32_t stored_crc = 0u;
            memcpy(&stored_crc, g_ps.sec_buf + sizeof(capture_pool_slot_t), 4u);
            if (g_ops.crc32(g_ps.sec_buf, (uint32_t)sizeof(capture_pool_slot_t)) != stored_crc) {
                ps_bit_clr(g_ps.hdr.cap_valid_bits, c);
                continue;
            }
            memcpy(&g_ps.caps[c], g_ps.sec_buf, sizeof(capture_pool_slot_t));
        }
        for (int ir = 0; ir < (int)CAB_IR_POOL_SIZE; ir++) {
            if (!ps_bit_get(h.ir_valid_bits, ir)) continue;
            uint32_t len = (uint32_t)sizeof(cab_ir_pool_slot_t) + 4u;
            if (!g_ops.read(ps_ir_flash_off(ir), g_ps.sec_buf, len)) {
                ps_bit_clr(g_ps.hdr.ir_valid_bits, ir);
                continue;
            }
            uint32_t stored_crc = 0u;
            memcpy(&stored_crc, g_ps.sec_buf + sizeof(cab_ir_pool_slot_t), 4u);
            if (g_ops.crc32(g_ps.sec_buf, (uint32_t)sizeof(cab_ir_pool_slot_t)) != stored_crc) {
                ps_bit_clr(g_ps.hdr.ir_valid_bits, ir);
                continue;
            }
            memcpy(&g_ps.irs[ir], g_ps.sec_buf, sizeof(cab_ir_pool_slot_t));
        }
        g_ps.from_flash = 0u;
        return PRESET_LOAD_V2;
    }

    int res = PRESET_LOAD_NONE;
    if (legacy_ok) res = ps_migrate_v1();
    g_ps.from_flash = 0u;
    return res;
}

/* ---- flash saving ---- */

COLD_TEXT static int ps_write_slot_pair(int pair, const uint32_t draft_bits[PS_MASK_WORDS],
                                       uint32_t written_slots[PS_MASK_WORDS]) {
    memset(g_ps.sec_buf, 0, PRESET_V2_SECTOR_BYTES);
    for (int half = 0; half < (int)PRESET_V2_SLOTS_PER_SEC; half++) {
        int s = pair * (int)PRESET_V2_SLOTS_PER_SEC + half;
        if (s >= DSP_NUM_SLOTS) break;
        preset_v2_t *dst = (preset_v2_t *)(g_ps.sec_buf + (uint32_t)half * PRESET_V2_SLOT_BYTES);
        if (draft_bits && ps_bit_get(draft_bits, s)) {
            /* Never leak unsaved edits of a sibling draft slot. */
            if (ps_bit_get(g_ps.hdr.slot_valid_bits, s)) {
                if (!preset_store_read_committed_slot(s, dst)) {
                    /* Committed sibling should exist but could not be read: abort rather than zeroing it. */
                    return 0;
                }
                ps_bit_set(g_ps.hdr.slot_valid_bits, s);
            } else {
                memset(dst, 0, sizeof(*dst));
                ps_bit_clr(g_ps.hdr.slot_valid_bits, s);
            }
            continue;
        }
        preset_v2_t *src = &g_ps.slots[s];
        if (src->base.valid == PS_SLOT_VALID_MAGIC) {
            src->magic      = PRESET_V2_REC_MAGIC;
            src->format_ver = PRESET_V2_REC_VER;
            src->crc32      = ps_rec_crc(src);
            memcpy(dst, src, sizeof(*dst));
            ps_bit_set(g_ps.hdr.slot_valid_bits, s);
        } else {
            memset(dst, 0, sizeof(*dst));
            ps_bit_clr(g_ps.hdr.slot_valid_bits, s);
        }
        if (written_slots) ps_bit_set(written_slots, s);
    }
    uint32_t off = PRESET_V2_SLOTS_OFF + (uint32_t)pair * PRESET_V2_SECTOR_BYTES;
    if (g_ps.hdr_on_flash && !ps_journal_write(off)) {
        return 0;
    }
    return g_ops.write_sector(off, g_ps.sec_buf, PRESET_V2_SECTOR_BYTES) != 0;
}

COLD_TEXT static int ps_write_cap(int idx) {
    memset(g_ps.sec_buf, 0, PRESET_V2_CAP_STRIDE);
    if (g_ps.caps[idx].valid == PS_CAP_VALID_MAGIC) {
        memcpy(g_ps.sec_buf, &g_ps.caps[idx], sizeof(capture_pool_slot_t));
        uint32_t crc = g_ops.crc32(g_ps.sec_buf, (uint32_t)sizeof(capture_pool_slot_t));
        memcpy(g_ps.sec_buf + sizeof(capture_pool_slot_t), &crc, 4u);
        ps_bit_set(g_ps.hdr.cap_valid_bits, idx);
    } else {
        ps_bit_clr(g_ps.hdr.cap_valid_bits, idx);
    }
    uint32_t off = ps_cap_flash_off(idx);
    if (g_ops.write_sector(off, g_ps.sec_buf, PRESET_V2_SECTOR_BYTES) == 0) return 0;
    if (g_ops.write_sector(off + PRESET_V2_SECTOR_BYTES,
                           g_ps.sec_buf + PRESET_V2_SECTOR_BYTES,
                           PRESET_V2_SECTOR_BYTES) == 0) return 0;
    return 1;
}

COLD_TEXT static int ps_write_ir(int idx) {
    memset(g_ps.sec_buf, 0, PRESET_V2_IR_STRIDE);
    uint32_t m = g_ps.irs[idx].valid;
    if (m == PS_IR_VALID_MAGIC || m == PS_IR_LONG_MAGIC || m == PS_IR_TAIL_MAGIC) {
        memcpy(g_ps.sec_buf, &g_ps.irs[idx], sizeof(cab_ir_pool_slot_t));
        uint32_t crc = g_ops.crc32(g_ps.sec_buf, (uint32_t)sizeof(cab_ir_pool_slot_t));
        memcpy(g_ps.sec_buf + sizeof(cab_ir_pool_slot_t), &crc, 4u);
        ps_bit_set(g_ps.hdr.ir_valid_bits, idx);
    } else {
        ps_bit_clr(g_ps.hdr.ir_valid_bits, idx);
    }
    return g_ops.write_sector(ps_ir_flash_off(idx), g_ps.sec_buf, PRESET_V2_IR_STRIDE) != 0;
}

COLD_TEXT static int ps_write_hdr(void) {
    g_ps.hdr.magic         = PRESET_V2_HDR_MAGIC;
    g_ps.hdr.version       = PRESET_V2_VERSION;
    g_ps.hdr.num_slots     = DSP_NUM_SLOTS;
    g_ps.hdr.cap_pool_size = DSP_CAP_POOL_SIZE;
    g_ps.hdr.ir_pool_size  = (uint16_t)CAB_IR_POOL_SIZE;
    g_ps.hdr.seq          += 1u;
    g_ps.hdr.crc32         = ps_hdr_crc(&g_ps.hdr);
    uint32_t dst_off = (g_ps.hdr.seq & 1u) ? PRESET_V2_HDR_B_OFF : PRESET_V2_HDR_A_OFF;
    return g_ops.write_sector(dst_off, (const uint8_t *)&g_ps.hdr, sizeof(g_ps.hdr)) != 0;
}

COLD_TEXT static void ps_mark_rec_assets(const preset_v2_t *rec,
                                          uint16_t cap_refs[DSP_CAP_POOL_SIZE],
                                          uint16_t ir_refs[CAB_IR_POOL_SIZE]) {
    uint8_t c1 = rec->base.nam1_cap_idx;
    uint8_t c2 = rec->base.nam2_cap_idx;
    if (c1 < DSP_CAP_POOL_SIZE) cap_refs[c1]++;
    if (c2 < DSP_CAP_POOL_SIZE) cap_refs[c2]++;
    uint8_t i1 = rec->base.cab1_ir_idx;
    uint8_t i2 = rec->base.cab2_ir_idx;
    if (i1 < CAB_IR_POOL_SIZE) {
        ir_refs[i1]++;
        if (g_ps.irs[i1].valid == PS_IR_LONG_MAGIC) {
            uint8_t t = (uint8_t)g_ps.irs[i1].name[23];
            if (t < CAB_IR_POOL_SIZE && g_ps.irs[t].valid == PS_IR_TAIL_MAGIC &&
                (uint8_t)g_ps.irs[t].name[23] == i1) {
                ir_refs[t]++;
            }
        }
    }
    if (i2 < CAB_IR_POOL_SIZE) {
        ir_refs[i2]++;
        if (g_ps.irs[i2].valid == PS_IR_LONG_MAGIC) {
            uint8_t t = (uint8_t)g_ps.irs[i2].name[23];
            if (t < CAB_IR_POOL_SIZE && g_ps.irs[t].valid == PS_IR_TAIL_MAGIC &&
                (uint8_t)g_ps.irs[t].name[23] == i2) {
                ir_refs[t]++;
            }
        }
    }
}

COLD_TEXT static int ps_asset_refs_ex(const uint32_t draft_bits[PS_MASK_WORDS],
                                      int include_committed_drafts,
                                      uint16_t cap_refs[DSP_CAP_POOL_SIZE],
                                      uint16_t ir_refs[CAB_IR_POOL_SIZE]) {
    memset(cap_refs, 0, (size_t)DSP_CAP_POOL_SIZE * sizeof(uint16_t));
    memset(ir_refs, 0, (size_t)CAB_IR_POOL_SIZE * sizeof(uint16_t));
    for (int s = 0; s < DSP_NUM_SLOTS; s++) {
        const preset_v2_t *rec = 0;
        if (draft_bits && ps_bit_get(draft_bits, s)) {
            if (include_committed_drafts) {
                /* Always preserve committed assets of draft slots (including v1_baseline fallback). */
                if (preset_store_read_committed_slot(s, g_ps.tmp_rec)) {
                    rec = g_ps.tmp_rec;
                } else {
                    int expect_committed = ps_bit_get(g_ps.hdr.slot_valid_bits, s) ||
                        (!g_ps.hdr_on_flash && g_ps.v1_migrated && s < (int)PRESET_V1_NUM_SLOTS &&
                         ((g_ps.v1_baseline_mask >> s) & 1u) != 0u);
                    if (expect_committed) return 0;
                    continue;
                }
            } else if (!g_ps.hdr_on_flash && g_ps.v1_migrated && s < (int)PRESET_V1_NUM_SLOTS &&
                       ((g_ps.v1_baseline_mask >> s) & 1u) != 0u) {
                /* On initial v1->v2 commit, draft slots still commit their v1_baseline record. */
                rec = &g_ps.v1_baseline[s];
            } else {
                continue;
            }
        } else if (g_ps.slots[s].base.valid == PS_SLOT_VALID_MAGIC) {
            rec = &g_ps.slots[s];
        } else {
            continue;
        }
        ps_mark_rec_assets(rec, cap_refs, ir_refs);
    }
    return 1;
}

COLD_TEXT static void ps_nondraft_asset_refs(const uint32_t draft_bits[PS_MASK_WORDS],
                                              uint16_t cap_refs[DSP_CAP_POOL_SIZE],
                                              uint16_t ir_refs[CAB_IR_POOL_SIZE]) {
    (void)ps_asset_refs_ex(draft_bits, 0, cap_refs, ir_refs);
}

/* Prune hdr.cap_valid_bits / hdr.ir_valid_bits for assets no longer referenced by any committed
 * slot so orphaned committed assets don't leak forever. Always preserves committed assets of
 * slots that currently hold unsaved draft edits. Aborts without clearing any bits if reading a
 * header-valid draft slot's committed record fails. */
COLD_TEXT static int ps_prune_unreferenced_committed_assets(const uint32_t draft_bits[PS_MASK_WORDS]) {
    uint16_t cap_refs[DSP_CAP_POOL_SIZE];
    uint16_t ir_refs[CAB_IR_POOL_SIZE];
    if (!ps_asset_refs_ex(draft_bits, 1, cap_refs, ir_refs)) {
        return 0;
    }
    int pruned = 0;
    for (int c = 0; c < DSP_CAP_POOL_SIZE; c++) {
        if (ps_bit_get(g_ps.hdr.cap_valid_bits, c) && cap_refs[c] == 0u) {
            ps_bit_clr(g_ps.hdr.cap_valid_bits, c);
            pruned = 1;
        }
    }
    for (int ir = 0; ir < (int)CAB_IR_POOL_SIZE; ir++) {
        if (ps_bit_get(g_ps.hdr.ir_valid_bits, ir) && ir_refs[ir] == 0u) {
            ps_bit_clr(g_ps.hdr.ir_valid_bits, ir);
            pruned = 1;
        }
    }
    return pruned;
}

COLD_TEXT static int ps_flush_assets(const uint32_t draft_bits[PS_MASK_WORDS],
                                     uint32_t written_caps[PS_MASK_WORDS],
                                     uint32_t written_irs[PS_MASK_WORDS]) {
    uint16_t nd_caps[DSP_CAP_POOL_SIZE];
    uint16_t nd_irs[CAB_IR_POOL_SIZE];
    ps_nondraft_asset_refs(draft_bits, nd_caps, nd_irs);
    int any_draft = (draft_bits && ps_bit_any(draft_bits));
    int wrote = 0;

    for (int c = 0; c < DSP_CAP_POOL_SIZE; c++) {
        if (!ps_bit_get(g_ps.dirty_caps, c)) continue;
        /* Only flush captures referenced by at least one non-draft valid slot.
         * Leave draft-only captures dirty in RAM until their draft slot is saved. */
        if (any_draft && nd_caps[c] == 0u) continue;
        if (!any_draft && nd_caps[c] == 0u && g_ps.caps[c].valid == PS_CAP_VALID_MAGIC) continue;
        if (!ps_write_cap(c)) return -1;
        ps_bit_set(written_caps, c);
        wrote = 1;
    }
    for (int ir = 0; ir < (int)CAB_IR_POOL_SIZE; ir++) {
        if (!ps_bit_get(g_ps.dirty_irs, ir)) continue;
        if (any_draft && nd_irs[ir] == 0u) continue;
        uint32_t m = g_ps.irs[ir].valid;
        if (!any_draft && nd_irs[ir] == 0u &&
            (m == PS_IR_VALID_MAGIC || m == PS_IR_LONG_MAGIC || m == PS_IR_TAIL_MAGIC)) continue;
        if (!ps_write_ir(ir)) return -1;
        ps_bit_set(written_irs, ir);
        wrote = 1;
    }
    return wrote;
}

COLD_TEXT static void ps_commit_clear_dirty(const uint32_t written_slots[PS_MASK_WORDS],
                                            const uint32_t written_caps[PS_MASK_WORDS],
                                            const uint32_t written_irs[PS_MASK_WORDS]) {
    for (unsigned w = 0u; w < PS_MASK_WORDS; w++) {
        g_ps.dirty_slots[w] &= ~written_slots[w];
        g_ps.dirty_caps[w]  &= ~written_caps[w];
        g_ps.dirty_irs[w]   &= ~written_irs[w];
    }
    g_ps.hdr_on_flash = 1u;
    if (g_ps.v1_migrated) {
        g_ps.v1_baseline_mask &= (uint16_t)~(written_slots[0] & 0xFFFFu);
        if (g_ps.v1_baseline_mask == 0u) g_ps.v1_migrated = 0u;
    }
}

/* On the very first v2 commit after a v1 migration, write ALL migrated v1 slot pairs (0..15)
 * using v1_baseline[s] for any slot currently in draft_bits, so every migrated preset advertised
 * in hdr.slot_valid_bits has its committed record and committed assets on v2 flash before OPS2
 * commits. */
COLD_TEXT static int ps_commit_initial_migration_pairs(int skip_pair,
                                                       const uint32_t draft_bits[PS_MASK_WORDS],
                                                       uint32_t written_slots[PS_MASK_WORDS]) {
    if (g_ps.hdr_on_flash || !g_ps.v1_migrated) return 1;
    int max_pairs = (int)((PRESET_V1_NUM_SLOTS + PRESET_V2_SLOTS_PER_SEC - 1u) / PRESET_V2_SLOTS_PER_SEC);
    for (int pair = 0; pair < max_pairs; pair++) {
        if (pair == skip_pair) continue;
        if (!ps_write_slot_pair(pair, draft_bits, written_slots)) return 0;
    }
    return 1;
}

COLD_TEXT int preset_store_save_slot(int slot, const uint32_t draft_bits[PS_MASK_WORDS]) {
    if (!g_ps.ready || !ps_valid_slot_idx(slot)) return 0;
    if (!g_ops.can_write()) return 0;
    if (draft_bits && ps_bit_get(draft_bits, slot)) return 1;

    preset_store_v2_hdr_t prev_hdr = g_ps.hdr;
    uint32_t written_slots[PS_MASK_WORDS];
    uint32_t written_caps[PS_MASK_WORDS];
    uint32_t written_irs[PS_MASK_WORDS];
    ps_bit_zero(written_slots);
    ps_bit_zero(written_caps);
    ps_bit_zero(written_irs);

    int pair = slot / (int)PRESET_V2_SLOTS_PER_SEC;
    if (!ps_write_slot_pair(pair, draft_bits, written_slots)) {
        g_ps.hdr = prev_hdr;
        return 0;
    }
    if (!ps_commit_initial_migration_pairs(pair, draft_bits, written_slots)) {
        g_ps.hdr = prev_hdr;
        return 0;
    }
    if (ps_flush_assets(draft_bits, written_caps, written_irs) < 0) {
        g_ps.hdr = prev_hdr;
        return 0;
    }
    uint32_t prune_draft[PS_MASK_WORDS];
    for (unsigned w = 0u; w < PS_MASK_WORDS; w++) {
        prune_draft[w] = (draft_bits ? draft_bits[w] : 0u) | (g_ps.dirty_slots[w] & ~written_slots[w]);
    }
    if (ps_prune_unreferenced_committed_assets(prune_draft)) {
        /* updated hdr valid bits will be committed below */
    }
    if (!ps_write_hdr()) {
        g_ps.hdr = prev_hdr;
        return 0;
    }
    if (g_ps.journal_dirty) (void)ps_journal_clear();
    ps_commit_clear_dirty(written_slots, written_caps, written_irs);
    if (g_ps.v1_migrated) {
        /* Initial v2 commit wrote all migrated baseline pairs; migration is complete. */
        g_ps.v1_migrated = 0u;
        g_ps.v1_baseline_mask = 0u;
    }
    return 1;
}

COLD_TEXT int preset_store_flush_dirty(const uint32_t draft_bits[PS_MASK_WORDS]) {
    if (!g_ps.ready) return 0;
    if (!g_ops.can_write()) return 0;

    int initial_mig = (!g_ps.hdr_on_flash && g_ps.v1_migrated);
    if (!initial_mig && g_ps.hdr_on_flash) {
        if (!ps_journal_replay_if_dirty()) {
            return 0;
        }
        /* Commit new assets first, then commit each dirty slot sector atomically
         * (OPJ2 snapshot -> write sector -> write header -> clear journal) so at most
         * one slot sector can ever be uncommitted or torn at any instant. */
        uint32_t written_caps[PS_MASK_WORDS];
        uint32_t written_irs[PS_MASK_WORDS];
        uint32_t zero_mask[PS_MASK_WORDS];
        ps_bit_zero(written_caps);
        ps_bit_zero(written_irs);
        ps_bit_zero(zero_mask);

        if (ps_bit_any(g_ps.dirty_caps) || ps_bit_any(g_ps.dirty_irs)) {
            preset_store_v2_hdr_t prev_hdr = g_ps.hdr;
            int af = ps_flush_assets(draft_bits, written_caps, written_irs);
            if (af < 0) {
                g_ps.hdr = prev_hdr;
                return 0;
            }
            if (af > 0) {
                if (!ps_write_hdr()) {
                    g_ps.hdr = prev_hdr;
                    return 0;
                }
                ps_commit_clear_dirty(zero_mask, written_caps, written_irs);
            }
        }

        for (int pair = 0; pair < (int)PRESET_V2_NUM_SECS; pair++) {
            int s0 = pair * (int)PRESET_V2_SLOTS_PER_SEC;
            int s1 = s0 + 1;
            int d0 = ps_bit_get(g_ps.dirty_slots, s0) && !(draft_bits && ps_bit_get(draft_bits, s0));
            int d1 = ps_valid_slot_idx(s1) && ps_bit_get(g_ps.dirty_slots, s1) &&
                     !(draft_bits && ps_bit_get(draft_bits, s1));
            if (!d0 && !d1) continue;

            preset_store_v2_hdr_t prev_hdr = g_ps.hdr;
            uint32_t written_slots[PS_MASK_WORDS];
            ps_bit_zero(written_slots);
            if (!ps_write_slot_pair(pair, draft_bits, written_slots)) {
                g_ps.hdr = prev_hdr;
                return 0;
            }
            if (!ps_write_hdr()) {
                g_ps.hdr = prev_hdr;
                return 0;
            }
            if (g_ps.journal_dirty) (void)ps_journal_clear();
            ps_commit_clear_dirty(written_slots, zero_mask, zero_mask);
        }

        preset_store_v2_hdr_t prev_hdr = g_ps.hdr;
        if (ps_prune_unreferenced_committed_assets(draft_bits)) {
            if (!ps_write_hdr()) {
                g_ps.hdr = prev_hdr;
                return 0;
            }
        }
        return 1;
    }

    preset_store_v2_hdr_t prev_hdr = g_ps.hdr;
    uint32_t written_slots[PS_MASK_WORDS];
    uint32_t written_caps[PS_MASK_WORDS];
    uint32_t written_irs[PS_MASK_WORDS];
    ps_bit_zero(written_slots);
    ps_bit_zero(written_caps);
    ps_bit_zero(written_irs);

    int hdr_dirty = 0;
    int mig_pairs = (int)((PRESET_V1_NUM_SLOTS + PRESET_V2_SLOTS_PER_SEC - 1u) / PRESET_V2_SLOTS_PER_SEC);
    for (int pair = 0; pair < (int)PRESET_V2_NUM_SECS; pair++) {
        int s0 = pair * (int)PRESET_V2_SLOTS_PER_SEC;
        int s1 = s0 + 1;
        int force_mig = initial_mig && pair < mig_pairs;
        int d0 = ps_bit_get(g_ps.dirty_slots, s0) && !(draft_bits && ps_bit_get(draft_bits, s0));
        int d1 = ps_valid_slot_idx(s1) && ps_bit_get(g_ps.dirty_slots, s1) &&
                 !(draft_bits && ps_bit_get(draft_bits, s1));
        if (!force_mig && !d0 && !d1) continue;
        if (!ps_write_slot_pair(pair, draft_bits, written_slots)) {
            g_ps.hdr = prev_hdr;
            return 0;
        }
        hdr_dirty = 1;
    }
    if (ps_bit_any(g_ps.dirty_caps) || ps_bit_any(g_ps.dirty_irs)) {
        int af = ps_flush_assets(draft_bits, written_caps, written_irs);
        if (af < 0) {
            g_ps.hdr = prev_hdr;
            return 0;
        }
        if (af > 0) hdr_dirty = 1;
    }
    int pruned = ps_prune_unreferenced_committed_assets(draft_bits);
    if (hdr_dirty || pruned) {
        if (!ps_write_hdr()) {
            g_ps.hdr = prev_hdr;
            return 0;
        }
        if (g_ps.journal_dirty) (void)ps_journal_clear();
        ps_commit_clear_dirty(written_slots, written_caps, written_irs);
        if (initial_mig) {
            g_ps.v1_migrated = 0u;
            g_ps.v1_baseline_mask = 0u;
        }
    }
    return 1;
}

/* ---- refcount & GC ---- */

COLD_TEXT void preset_store_cap_refcounts(uint16_t out_refs[DSP_CAP_POOL_SIZE]) {
    memset(out_refs, 0, (size_t)DSP_CAP_POOL_SIZE * sizeof(uint16_t));
    if (!g_ps.ready) return;
    for (int s = 0; s < DSP_NUM_SLOTS; s++) {
        if (g_ps.slots[s].base.valid != PS_SLOT_VALID_MAGIC) continue;
        uint8_t c1 = g_ps.slots[s].base.nam1_cap_idx;
        uint8_t c2 = g_ps.slots[s].base.nam2_cap_idx;
        if (c1 < DSP_CAP_POOL_SIZE) out_refs[c1]++;
        if (c2 < DSP_CAP_POOL_SIZE) out_refs[c2]++;
    }
}

COLD_TEXT void preset_store_ir_refcounts(uint16_t out_refs[CAB_IR_POOL_SIZE]) {
    memset(out_refs, 0, (size_t)CAB_IR_POOL_SIZE * sizeof(uint16_t));
    if (!g_ps.ready) return;
    for (int s = 0; s < DSP_NUM_SLOTS; s++) {
        if (g_ps.slots[s].base.valid != PS_SLOT_VALID_MAGIC) continue;
        uint8_t i1 = g_ps.slots[s].base.cab1_ir_idx;
        uint8_t i2 = g_ps.slots[s].base.cab2_ir_idx;
        if (i1 < CAB_IR_POOL_SIZE) {
            out_refs[i1]++;
            if (g_ps.irs[i1].valid == PS_IR_LONG_MAGIC) {
                uint8_t t = (uint8_t)g_ps.irs[i1].name[23];
                if (t < CAB_IR_POOL_SIZE && g_ps.irs[t].valid == PS_IR_TAIL_MAGIC &&
                    (uint8_t)g_ps.irs[t].name[23] == i1) {
                    out_refs[t]++;
                }
            }
        }
        if (i2 < CAB_IR_POOL_SIZE) {
            out_refs[i2]++;
            if (g_ps.irs[i2].valid == PS_IR_LONG_MAGIC) {
                uint8_t t = (uint8_t)g_ps.irs[i2].name[23];
                if (t < CAB_IR_POOL_SIZE && g_ps.irs[t].valid == PS_IR_TAIL_MAGIC &&
                    (uint8_t)g_ps.irs[t].name[23] == i2) {
                    out_refs[t]++;
                }
            }
        }
    }
}

COLD_TEXT int preset_store_gc(void) {
    if (!g_ps.ready) return 0;
    uint16_t cap_refs[DSP_CAP_POOL_SIZE];
    uint16_t ir_refs[CAB_IR_POOL_SIZE];
    preset_store_cap_refcounts(cap_refs);
    preset_store_ir_refcounts(ir_refs);
    int freed = 0;
    for (int c = 0; c < DSP_CAP_POOL_SIZE; c++) {
        if (g_ps.caps[c].valid == PS_CAP_VALID_MAGIC && cap_refs[c] == 0u &&
            !preset_store_cap_in_committed(c, -1)) {
            g_ps.caps[c].valid = 0u;
            ps_bit_set(g_ps.dirty_caps, c);
            freed++;
        }
    }
    for (int ir = 0; ir < (int)CAB_IR_POOL_SIZE; ir++) {
        uint32_t m = g_ps.irs[ir].valid;
        if ((m == PS_IR_VALID_MAGIC || m == PS_IR_LONG_MAGIC || m == PS_IR_TAIL_MAGIC) &&
            ir_refs[ir] == 0u && !preset_store_ir_in_committed(ir, -1)) {
            g_ps.irs[ir].valid = 0u;
            ps_bit_set(g_ps.dirty_irs, ir);
            freed++;
        }
    }
    return freed;
}
