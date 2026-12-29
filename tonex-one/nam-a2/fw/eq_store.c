/* Multiband EQ settings per block (fw v1.3.77, #92): see eq_store.h. All cold code, data in SDRAM. */
#include <stddef.h>
#include <string.h>

#include "eq_store.h"
#include "cold.h"
#include "dsp.h"
#include "preset_store.h"
#include "qspi_ro.h"
#include "sdram.h"

#define EQS_MAGIC     0x31535145u /* "EQS1" */
#define EQS_SLOTS     16u
#define EQS_REC_BYTES (1u + EQ_WIRE_LEN)
#define EQS_IMG_BYTES (EQS_FLASH_SECTORS * 4096u)

typedef struct {
    uint32_t magic;
    uint16_t used;  /* record bytes after the header */
    uint16_t count; /* records */
    uint32_t crc32; /* of `used` and the records */
} eqs_hdr_t;

/* Every record of every slot fits: the store can't overflow. */
typedef char eqs_fits_check[(sizeof(eqs_hdr_t) + EQS_SLOTS * EQS_BLOCKS * EQS_REC_BYTES <= EQS_IMG_BYTES) ? 1 : -1];
typedef char eq_wire_size_check[(sizeof(eq_ext_cfg_t) == EQ_WIRE_LEN) ? 1 : -1];

static eq_ext_cfg_t *g_eqs_live; /* [EQS_BLOCKS]: what each block of the live preset plays */
static eq_ext_cfg_t *g_eqs_slot; /* [EQS_SLOTS][EQS_BLOCKS]: EQ_FLAG_VALID = the block's own setting */
static uint8_t      *g_eqs_img;  /* flash image being written, EQS_IMG_BYTES */
static uint8_t      *g_eqs_old;  /* flash image read back, EQS_IMG_BYTES */

/* ---- wire format (shared with the SysEx handlers) ---- */

COLD_TEXT void eq_to_wire(const eq_ext_cfg_t *c, uint8_t w[EQ_WIRE_LEN]) {
    for (unsigned k = 0; k < EQ_EXT_MAX_BANDS; k++) {
        w[k * 3u + 0u] = c->bands[k].freq_cc & 0x7Fu;
        w[k * 3u + 1u] = c->bands[k].gain_cc & 0x7Fu;
        w[k * 3u + 2u] = c->bands[k].q_cc    & 0x7Fu;
    }
    w[30] = c->level_cc & 0x7Fu;
    w[31] = (c->flags | EQ_FLAG_VALID) & 0x7Fu;
}

COLD_TEXT void eq_from_wire(eq_ext_cfg_t *c, const uint8_t w[EQ_WIRE_LEN]) {
    for (unsigned k = 0; k < EQ_EXT_MAX_BANDS; k++) {
        c->bands[k].freq_cc = w[k * 3u + 0u] & 0x7Fu;
        c->bands[k].gain_cc = w[k * 3u + 1u] & 0x7Fu;
        c->bands[k].q_cc    = w[k * 3u + 2u] & 0x7Fu;
    }
    c->level_cc = w[30] & 0x7Fu;
    c->flags    = (w[31] | EQ_FLAG_VALID) & 0x7Fu;
}

/* `c` as the engine keeps it: 7-bit bytes, the defaults for a config without EQ_FLAG_VALID. */
COLD_TEXT static void eqs_clean(eq_ext_cfg_t *d, const eq_ext_cfg_t *c) {
    if (!c || (c->flags & EQ_FLAG_VALID) == 0u) {
        fx_eq_ext_default(d);
        return;
    }
    uint8_t w[EQ_WIRE_LEN];
    eq_to_wire(c, w);
    eq_from_wire(d, w);
}

COLD_TEXT static int eqs_same(const eq_ext_cfg_t *a, const eq_ext_cfg_t *b) {
    return memcmp(a, b, sizeof(*a)) == 0;
}

COLD_TEXT static int eqs_ok_slot(int slot) {
    return slot >= 0 && slot < (preset_store_ready() ? DSP_NUM_SLOTS : (int)EQS_SLOTS);
}
COLD_TEXT static int eqs_ok_block(int sidx) { return sidx >= 0 && sidx < (int)EQS_BLOCKS; }
COLD_TEXT static eq_ext_cfg_t *eqs_rec(int slot, int sidx) {
    if (preset_store_ready()) {
        preset_v2_t *p = preset_store_slot(slot);
        return p ? &p->blk_eq[sidx] : 0;
    }
    return &g_eqs_slot[slot * (int)EQS_BLOCKS + sidx];
}

/* ---- the store ---- */

COLD_TEXT int eqs_ready(void) { return g_eqs_live != 0; }

COLD_TEXT void eqs_init(void) {
    if (preset_store_ready()) {
        if (!g_eqs_live) {
            eq_ext_cfg_t *live = (eq_ext_cfg_t *)sdram_alloc(EQS_BLOCKS * sizeof(eq_ext_cfg_t));
            if (!live) return;
            g_eqs_live = live;
        }
        for (unsigned b = 0; b < EQS_BLOCKS; b++) fx_eq_ext_default(&g_eqs_live[b]);
        return;
    }
    if (!g_eqs_img) {
        eq_ext_cfg_t *live = (eq_ext_cfg_t *)sdram_alloc(EQS_BLOCKS * sizeof(eq_ext_cfg_t));
        eq_ext_cfg_t *slots = live ? (eq_ext_cfg_t *)sdram_alloc(EQS_SLOTS * EQS_BLOCKS * sizeof(eq_ext_cfg_t)) : 0;
        uint8_t *old = slots ? (uint8_t *)sdram_alloc(EQS_IMG_BYTES) : 0;
        uint8_t *img = old ? (uint8_t *)sdram_alloc(EQS_IMG_BYTES) : 0;
        if (!img) return; /* no SDRAM: every block plays the preset's setting */
        g_eqs_old  = old;
        g_eqs_live = live;
        g_eqs_slot = slots;
        g_eqs_img  = img;
    }
    for (unsigned b = 0; b < EQS_BLOCKS; b++) fx_eq_ext_default(&g_eqs_live[b]);
    memset(g_eqs_slot, 0, EQS_SLOTS * EQS_BLOCKS * sizeof(eq_ext_cfg_t));
}

COLD_TEXT void eqs_slot_load(int slot, const eq_ext_cfg_t *legacy) {
    if (!g_eqs_live || !eqs_ok_slot(slot)) return;
    for (int b = 0; b < (int)EQS_BLOCKS; b++) {
        if (preset_store_ready()) {
            preset_v2_t *p = preset_store_slot(slot);
            const eq_ext_cfg_t *own = (p && ((p->blk_eq_mask >> b) & 1u)) ? &p->blk_eq[b] : 0;
            eqs_clean(&g_eqs_live[b], (own && (own->flags & EQ_FLAG_VALID) != 0u) ? own : legacy);
        } else {
            const eq_ext_cfg_t *own = eqs_rec(slot, b);
            eqs_clean(&g_eqs_live[b], ((own->flags & EQ_FLAG_VALID) != 0u) ? own : legacy);
        }
    }
}

COLD_TEXT void eqs_live_apply(void) {
    if (!g_eqs_live) return;
    for (int b = 0; b < (int)EQS_BLOCKS; b++) fx_set_eq_ext_block(b, &g_eqs_live[b]);
}

COLD_TEXT void eqs_live_stage(int sidx, const eq_ext_cfg_t *c) {
    if (!g_eqs_live || !eqs_ok_block(sidx)) return;
    eqs_clean(&g_eqs_live[sidx], c);
}

COLD_TEXT void eqs_live_set(int sidx, const eq_ext_cfg_t *c) {
    if (!g_eqs_live || !eqs_ok_block(sidx)) return;
    eqs_clean(&g_eqs_live[sidx], c);
    fx_set_eq_ext_block(sidx, &g_eqs_live[sidx]);
}

COLD_TEXT void eqs_live_set_all(const eq_ext_cfg_t *c) {
    for (int b = 0; b < (int)EQS_BLOCKS; b++) eqs_live_set(b, c);
}

COLD_TEXT void eqs_live_get(int sidx, const eq_ext_cfg_t *legacy, eq_ext_cfg_t *out) {
    if (g_eqs_live && eqs_ok_block(sidx)) *out = g_eqs_live[sidx];
    else eqs_clean(out, legacy);
}

COLD_TEXT void eqs_slot_save(int slot, const eq_ext_cfg_t *legacy) {
    if (!g_eqs_live || !eqs_ok_slot(slot)) return;
    eq_ext_cfg_t base;
    eqs_clean(&base, legacy);
    if (preset_store_ready()) {
        preset_v2_t *p = preset_store_slot(slot);
        if (!p) return;
        uint16_t mask = 0u;
        for (int b = 0; b < (int)EQS_BLOCKS; b++) {
            if (eqs_same(&g_eqs_live[b], &base)) {
                memset(&p->blk_eq[b], 0, sizeof(p->blk_eq[b]));
            } else {
                p->blk_eq[b] = g_eqs_live[b];
                mask |= (uint16_t)(1u << b);
            }
        }
        p->blk_eq_mask = mask;
        preset_store_mark_slot_dirty(slot);
        return;
    }
    for (int b = 0; b < (int)EQS_BLOCKS; b++) {
        eq_ext_cfg_t *rec = eqs_rec(slot, b);
        if (eqs_same(&g_eqs_live[b], &base)) memset(rec, 0, sizeof(*rec)); /* follows the preset's */
        else *rec = g_eqs_live[b];
    }
}

COLD_TEXT void eqs_slot_clear(int slot) {
    if (!g_eqs_live || !eqs_ok_slot(slot)) return;
    if (preset_store_ready()) {
        preset_v2_t *p = preset_store_slot(slot);
        if (p) {
            p->blk_eq_mask = 0u;
            memset(p->blk_eq, 0, sizeof(p->blk_eq));
            preset_store_mark_slot_dirty(slot);
        }
        return;
    }
    memset(eqs_rec(slot, 0), 0, EQS_BLOCKS * sizeof(eq_ext_cfg_t));
}

COLD_TEXT void eqs_slot_set_all(int slot) { eqs_slot_clear(slot); }

COLD_TEXT void eqs_slot_copy(int src, int dst) {
    if (!g_eqs_live || !eqs_ok_slot(src) || !eqs_ok_slot(dst) || src == dst) return;
    if (preset_store_ready()) {
        preset_v2_t *ps = preset_store_slot(src);
        preset_v2_t *pd = preset_store_slot(dst);
        if (ps && pd) {
            pd->blk_eq_mask = ps->blk_eq_mask;
            memcpy(pd->blk_eq, ps->blk_eq, sizeof(pd->blk_eq));
            preset_store_mark_slot_dirty(dst);
        }
        return;
    }
    memcpy(eqs_rec(dst, 0), eqs_rec(src, 0), EQS_BLOCKS * sizeof(eq_ext_cfg_t));
}

COLD_TEXT void eqs_slot_get(int slot, int sidx, const eq_ext_cfg_t *legacy, eq_ext_cfg_t *out) {
    if (g_eqs_live && eqs_ok_slot(slot) && eqs_ok_block(sidx)) {
        if (preset_store_ready()) {
            preset_v2_t *p = preset_store_slot(slot);
            const eq_ext_cfg_t *own = (p && ((p->blk_eq_mask >> sidx) & 1u)) ? &p->blk_eq[sidx] : 0;
            eqs_clean(out, (own && (own->flags & EQ_FLAG_VALID) != 0u) ? own : legacy);
            return;
        }
        const eq_ext_cfg_t *own = eqs_rec(slot, sidx);
        eqs_clean(out, (own && (own->flags & EQ_FLAG_VALID) != 0u) ? own : legacy);
        return;
    }
    eqs_clean(out, legacy);
}

COLD_TEXT void eqs_slot_set(int slot, int sidx, const eq_ext_cfg_t *c) {
    if (!g_eqs_live || !eqs_ok_slot(slot) || !eqs_ok_block(sidx)) return;
    if (preset_store_ready()) {
        preset_v2_t *p = preset_store_slot(slot);
        if (p) {
            eqs_clean(&p->blk_eq[sidx], c);
            p->blk_eq_mask |= (uint16_t)(1u << sidx);
            preset_store_mark_slot_dirty(slot);
        }
        return;
    }
    eqs_clean(eqs_rec(slot, sidx), c);
}

COLD_TEXT int eqs_live_differs(int slot, const eq_ext_cfg_t *slot_legacy) {
    if (!g_eqs_live || !eqs_ok_slot(slot)) return 0;
    for (int b = 0; b < (int)EQS_BLOCKS; b++) {
        eq_ext_cfg_t saved;
        eqs_slot_get(slot, b, slot_legacy, &saved);
        if (!eqs_same(&g_eqs_live[b], &saved)) return 1;
    }
    return 0;
}

/* ---- flash ---- */

COLD_TEXT static uint32_t eqs_crc(const eqs_hdr_t *h, const uint8_t *recs) {
    uint32_t c = qspi_crc32_update(0xFFFFFFFFu, (const uint8_t *)&h->used, 4u);
    return ~qspi_crc32_update(c, recs, h->used);
}

/* The sectors at EQS_FLASH_OFF into `buf` (EQS_IMG_BYTES): the record bytes, or 0 when they hold none. */
COLD_TEXT static uint32_t eqs_read_flash(uint8_t *buf, int from_flash) {
    if (from_flash) memcpy(buf, (const void *)(0x60000000u + EQS_FLASH_OFF), EQS_IMG_BYTES);
    else if (!qspi_ro_read(EQS_FLASH_OFF, buf, EQS_IMG_BYTES)) return 0u;
    eqs_hdr_t h;
    memcpy(&h, buf, sizeof(h));
    if (h.magic != EQS_MAGIC || h.used > EQS_IMG_BYTES - sizeof(h) || h.used != h.count * EQS_REC_BYTES) return 0u;
    const uint8_t *recs = buf + sizeof(h);
    if (eqs_crc(&h, recs) != h.crc32) return 0u;
    for (uint32_t off = 0u; off < h.used; off += EQS_REC_BYTES) {
        if ((recs[off] >> 4) >= EQS_SLOTS || (recs[off] & 0x0Fu) >= EQS_BLOCKS) return 0u;
        for (uint32_t i = 1u; i < EQS_REC_BYTES; i++) {
            if (recs[off + i] & 0x80u) return 0u;
        }
    }
    return h.used;
}

COLD_TEXT void eqs_load_flash(int from_flash) {
    if (preset_store_ready() || !g_eqs_img) return;
    memset(g_eqs_slot, 0, EQS_SLOTS * EQS_BLOCKS * sizeof(eq_ext_cfg_t));
    uint32_t used = eqs_read_flash(g_eqs_old, from_flash);
    const uint8_t *recs = g_eqs_old + sizeof(eqs_hdr_t);
    for (uint32_t off = 0u; off < used; off += EQS_REC_BYTES) {
        eq_from_wire(eqs_rec(recs[off] >> 4, recs[off] & 0x0Fu), &recs[off + 1u]);
    }
}

/* Appends record { slot, block, wire } to the image. */
COLD_TEXT static void eqs_img_add(eqs_hdr_t *h, uint32_t slot, uint32_t sidx, const uint8_t *wire) {
    uint8_t *r = g_eqs_img + sizeof(*h) + h->used;
    r[0] = (uint8_t)((slot << 4) | sidx);
    memcpy(&r[1], wire, EQ_WIRE_LEN);
    h->used = (uint16_t)(h->used + EQS_REC_BYTES);
    h->count++;
}

COLD_TEXT int eqs_save_flash(uint16_t draft_mask) {
    if (preset_store_ready() || !g_eqs_img) return 1;
    eqs_hdr_t h = { EQS_MAGIC, 0u, 0u, 0u };
    /* Slots with unsaved edits keep what flash holds for them (as the preset pool does). */
    uint32_t old_used = draft_mask ? eqs_read_flash(g_eqs_old, 0) : 0u;
    const uint8_t *old = g_eqs_old + sizeof(eqs_hdr_t);
    for (uint32_t off = 0u; off < old_used; off += EQS_REC_BYTES) {
        if ((draft_mask >> (old[off] >> 4)) & 1u) eqs_img_add(&h, old[off] >> 4, old[off] & 0x0Fu, &old[off + 1u]);
    }
    for (uint32_t s = 0u; s < EQS_SLOTS; s++) {
        if ((draft_mask >> s) & 1u) continue;
        for (uint32_t b = 0u; b < EQS_BLOCKS; b++) {
            const eq_ext_cfg_t *rec = eqs_rec((int)s, (int)b);
            if ((rec->flags & EQ_FLAG_VALID) == 0u) continue;
            uint8_t w[EQ_WIRE_LEN];
            eq_to_wire(rec, w);
            eqs_img_add(&h, s, b, w);
        }
    }
    h.crc32 = eqs_crc(&h, g_eqs_img + sizeof(h));
    memcpy(g_eqs_img, &h, sizeof(h));
    uint32_t total = (uint32_t)sizeof(h) + h.used;
    int ok = qspi_write_sector_verified(EQS_FLASH_OFF, g_eqs_img, total < 4096u ? total : 4096u) != 0;
    if (ok && total > 4096u) {
        ok = qspi_write_sector_verified(EQS_FLASH_OFF + 4096u, g_eqs_img + 4096u, total - 4096u) != 0;
    }
    return ok;
}
