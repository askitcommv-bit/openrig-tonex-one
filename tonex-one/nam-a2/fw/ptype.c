/* Per-type settings (fw v1.3.55): see ptype.h. Cold code: it runs on a type switch, a preset
 * switch, a save and a SysEx request, never at audio rate. */
#include <stddef.h>
#include <string.h>

#include "ptype.h"
#include "cab_ir.h"
#include "cold.h"
#include "dsp.h"
#include "eq_store.h"
#include "freeze.h"
#include "fx.h"
#include "midi_map.h"
#include "qspi_ro.h"
#include "sdram.h"
#include "tempo.h"

#define TT_RO COLD_RODATA
#include "type_table.h"

#define PT_MAGIC     0x31595450u /* "PTY1" (legacy v1) */
#define PT_V2_MAGIC  0x32595450u /* "PTY2" (v2 16 KB region) */
#define PT_REC_HDR   4u          /* <slot> <block> <key> <len> */
#define PT_CAT_LIMIT 2u          /* Delay / Reverb / Pitch / Mod 1 per preset (pod-midi fx_category_limit) */
#define PT_ROTARY_SUB   5u       /* Mod 2 Rotary Speaker */
#define PT_ROTARY_LIMIT 2u

typedef struct {
    uint32_t magic;
    uint16_t used;  /* record bytes after this header */
    uint16_t count;
    uint32_t crc32; /* over used, count and the records */
} pt_hdr_t;         /* 12 B */
#define PT_SECTOR_RECS (PT_V2_BYTES - (uint32_t)sizeof(pt_hdr_t))
#define PT_LEGACY_RECS (PT_SECTOR_BYTES - (uint32_t)sizeof(pt_hdr_t))

static uint8_t *g_pt;     /* PT_RAM_BYTES of records */
static uint8_t *g_pt_img; /* v2 image (16 KB) or a slot's records being copied */
static uint8_t *g_pt_old; /* existing v2 region in flash (save with drafts) */
static uint32_t g_pt_used;
static uint8_t  g_pt_boot_from_flash;
static uint8_t  g_pt_install_finalize;

COLD_TEXT void pt_set_install_finalize(int on) { g_pt_install_finalize = on ? 1u : 0u; }

/* ---- type table ---- */

static int pt_assignable(uint8_t block) { return fx_slot_index(block) >= 0; }
static int pt_is_amp(uint8_t block) { return block == FX_NAM1 || block == FX_NAM2; }
static int pt_is_cab(uint8_t block) { return block == FX_CAB1 || block == FX_CAB2; }

/* What a type is called in the memory: its number with the category spelled out for the effect slots
 * (fx_type_of; the Feedbacker's Hold is a mode, not a type), the model number for amps and cabs. */
COLD_TEXT static uint8_t pt_key(uint8_t block, uint8_t model) {
    if (pt_assignable(block)) {
        uint8_t type = fx_type_of(block, model);
        return ((type >> 3) == FXCAT_FEEDBACK) ? (uint8_t)(type & ~4u) : type;
    }
    return model & 0x7Fu;
}

COLD_TEXT static const tt_info_t *pt_info(uint8_t block, uint8_t model) {
    if (pt_assignable(block)) {
        const uint8_t type = fx_type_of(block, model);
        return &TT_FX[type >> 3][type & 7u];
    }
    if (model >= 17u) return 0;
    if (pt_is_amp(block)) return &TT_AMP[model];
    if (pt_is_cab(block)) return &TT_CAB[model];
    return 0;
}

COLD_TEXT int pt_extra_value(uint8_t block, uint8_t model, uint8_t idx, uint8_t cc) {
    if (block >= FX_NUM_BLOCKS) return -1;
    cc &= 0x7Fu;
    if (idx == MM_EX_OUTPUT_LEVEL) return cc ? cc : 1; /* 0 = never set, 0 dB */
    if (!pt_assignable(block)) return -1;
    const uint8_t type = fx_type_of(block, model);
    for (uint32_t i = 0u; i < sizeof(TT_EXTRA) / sizeof(TT_EXTRA[0]); i++) {
        const tt_extra_t *x = &TT_EXTRA[i];
        if (x->type != type || x->idx != idx) continue;
        if (x->range >= 2u) return (int)(((uint32_t)cc * x->range) / 128u);
        return (cc < x->range) ? x->range : cc;
    }
    return -1;
}

/* Sections a type owns. */
COLD_TEXT static uint8_t pt_sections(uint8_t block, uint8_t model) {
    const tt_info_t *t = pt_info(block, model);
    if (!t || !(t->flags & TT_KNOWN)) return 0u;
    uint8_t m = 0u;
    if (t->flags & TT_WET_CUTS) m |= PT_SEC_WET;
    if (t->flags & TT_KILL_DRY) m |= PT_SEC_KILL;
    if (t->flags & TT_GATE_SC)  m |= PT_SEC_GATE_SC;
    if (t->flags & TT_EQ_CUTS)  m |= PT_SEC_EQ_CUTS;
    if (t->eq >= 2u)            m |= PT_SEC_EQ_BAND;
    if (t->flags & TT_CAB_MIC)  m |= PT_SEC_CAB_MIC;
    return m;
}

COLD_TEXT static int pt_section_len(uint8_t sec) {
    switch (sec) {
    case PT_SEC_WET:     return 2;
    case PT_SEC_KILL:    return 1;
    case PT_SEC_GATE_SC: return 1;
    case PT_SEC_EQ_CUTS: return 3;
    case PT_SEC_EQ_BAND: return 32;
    case PT_SEC_CAB_MIC: return 12;
    default:             return 0;
    }
}

/* Payload length the mask asks for; -1 for a mask with unknown bits. */
COLD_TEXT static int pt_payload_len(uint8_t mask) {
    if (mask & 0xC0u) return -1;
    int n = 6;
    for (uint8_t b = 1u; b < 0x40u; b <<= 1) {
        if (mask & b) n += pt_section_len(b);
    }
    return n;
}

/* ---- the record store ---- */

COLD_TEXT void pt_init(void) {
    if (!g_pt) {
        uint8_t *a = (uint8_t *)sdram_alloc(PT_RAM_BYTES);
        uint8_t *b = a ? (uint8_t *)sdram_alloc(PT_V2_BYTES) : 0;
        uint8_t *c = b ? (uint8_t *)sdram_alloc(PT_V2_BYTES) : 0;
        if (!c) return; /* no SDRAM: nothing is remembered */
        g_pt = a;
        g_pt_img = b;
        g_pt_old = c;
    }
    g_pt_used = 0u;
    g_pt_boot_from_flash = 0u;
}

COLD_TEXT static uint32_t pt_rec_len(uint32_t off) { return PT_REC_HDR + g_pt[off + 3u]; }

COLD_TEXT static int pt_find(uint8_t tag, uint8_t block, uint8_t key) {
    for (uint32_t off = 0u; off < g_pt_used; off += pt_rec_len(off)) {
        if (g_pt[off] == tag && g_pt[off + 1u] == block && g_pt[off + 2u] == key) return (int)off;
    }
    return -1;
}

COLD_TEXT static void pt_del(uint32_t off) {
    uint32_t n = pt_rec_len(off);
    /* Down by n: a forward copy is safe (no memmove in the firmware's freestanding build). */
    for (uint32_t i = off; i + n < g_pt_used; i++) g_pt[i] = g_pt[i + n];
    g_pt_used -= n;
}

COLD_TEXT static void pt_del_tag(uint8_t tag) {
    uint32_t off = 0u;
    while (off < g_pt_used) {
        if (g_pt[off] == tag) pt_del(off);
        else off += pt_rec_len(off);
    }
}

/* Adds a record as the newest (replacing the one for the same type). A full store forgets the
 * oldest saved memory first, the live preset's last. */
COLD_TEXT static void pt_put(uint8_t tag, uint8_t block, uint8_t key, const uint8_t *pl, uint32_t len) {
    if (!g_pt || len > PT_PAYLOAD_MAX) return;
    int old = pt_find(tag, block, key);
    if (old >= 0) pt_del((uint32_t)old);
    uint32_t need = PT_REC_HDR + len;
    while (g_pt_used + need > PT_RAM_BYTES) {
        uint32_t victim = 0u, off = 0u;
        int found = 0;
        for (; off < g_pt_used; off += pt_rec_len(off)) {
            if (g_pt[off] != PT_SLOT_LIVE) { victim = off; found = 1; break; }
        }
        if (!found) victim = 0u;
        pt_del(victim);
    }
    uint8_t *r = g_pt + g_pt_used;
    r[0] = tag;
    r[1] = block;
    r[2] = key;
    r[3] = (uint8_t)len;
    memcpy(r + PT_REC_HDR, pl, len);
    g_pt_used += need;
}

/* The records of `src` copied as `dst` (whose own records go first). */
COLD_TEXT static void pt_copy_tag(uint8_t src, uint8_t dst) {
    if (!g_pt || src == dst) return;
    pt_del_tag(dst);
    uint32_t n = 0u;
    for (uint32_t off = 0u; off < g_pt_used; off += pt_rec_len(off)) {
        uint32_t len = pt_rec_len(off);
        if (g_pt[off] != src) continue;
        if (n + len > PT_SECTOR_BYTES) break; /* one slot never holds more than a sector */
        memcpy(g_pt_img + n, g_pt + off, len);
        n += len;
    }
    for (uint32_t off = 0u; off < n; off += PT_REC_HDR + g_pt_img[off + 3u]) {
        const uint8_t *r = g_pt_img + off;
        pt_put(dst, r[1], r[2], r + PT_REC_HDR, r[3]);
    }
}

COLD_TEXT void pt_slot_load(int slot) {
    if (slot >= 0 && slot < DSP_NUM_SLOTS) pt_copy_tag((uint8_t)slot, PT_SLOT_LIVE);
}

COLD_TEXT void pt_slot_save(int slot) {
    if (slot >= 0 && slot < DSP_NUM_SLOTS) pt_copy_tag(PT_SLOT_LIVE, (uint8_t)slot);
}

COLD_TEXT void pt_slot_clear(int slot) {
    if (g_pt && slot >= 0 && slot < DSP_NUM_SLOTS) pt_del_tag((uint8_t)slot);
}

COLD_TEXT void pt_slot_copy(int src, int dst) {
    if (src >= 0 && src < DSP_NUM_SLOTS && dst >= 0 && dst < DSP_NUM_SLOTS) pt_copy_tag((uint8_t)src, (uint8_t)dst);
}

/* ---- flash ---- */

COLD_TEXT static uint32_t pt_crc(const pt_hdr_t *h, const uint8_t *recs) {
    uint32_t c = qspi_crc32_update(0xFFFFFFFFu, (const uint8_t *)&h->used, 4u);
    return ~qspi_crc32_update(c, recs, h->used);
}

/* A record list that parses to its end, every record well formed. */
COLD_TEXT static int pt_recs_valid(const uint8_t *recs, uint32_t used, uint32_t count) {
    uint32_t off = 0u, n = 0u;
    while (off < used) {
        if (used - off < PT_REC_HDR) return 0;
        const uint8_t *r = recs + off;
        if (r[0] >= (uint8_t)DSP_NUM_SLOTS || r[1] >= FX_NUM_BLOCKS || r[3] > PT_PAYLOAD_MAX || used - off < PT_REC_HDR + r[3]) return 0;
        off += PT_REC_HDR + r[3];
        n++;
    }
    return n == count;
}

static int pt_draft_get(const uint32_t draft_bits[5], uint8_t slot) {
    if (!draft_bits || slot >= (uint8_t)DSP_NUM_SLOTS) return 0;
    return (int)((draft_bits[(unsigned)slot >> 5] >> ((unsigned)slot & 31u)) & 1u);
}

/* Reads a ptype region (`flash_off`, `region_bytes`) into `buf`.
 * Writes record bytes to `*used_out` (may be 0 for a valid empty header).
 * Returns 1 if header+CRC+records are valid, 0 if absent/corrupt. */
COLD_TEXT static int pt_read_region(uint8_t *buf, uint32_t flash_off, uint32_t region_bytes,
                                  uint32_t expected_magic, int from_flash, uint32_t *used_out) {
    if (used_out) *used_out = 0u;
    if (from_flash) memcpy(buf, (const void *)(uintptr_t)(0x60000000u + flash_off), region_bytes);
    else if (!qspi_ro_read(flash_off, buf, region_bytes)) return 0;
    pt_hdr_t h;
    memcpy(&h, buf, sizeof(h));
    uint32_t max_recs = region_bytes - (uint32_t)sizeof(pt_hdr_t);
    if (h.magic != expected_magic || h.used > max_recs) return 0;
    const uint8_t *recs = buf + sizeof(h);
    if (pt_crc(&h, recs) != h.crc32 || !pt_recs_valid(recs, h.used, h.count)) return 0;
    if (used_out) *used_out = h.used;
    return 1;
}

COLD_TEXT void pt_set_boot_from_flash(int from_flash) {
    g_pt_boot_from_flash = from_flash ? 1u : 0u;
}

COLD_TEXT void pt_load_flash(int from_flash) {
    g_pt_boot_from_flash = from_flash ? 1u : 0u;
    if (!g_pt) return;
    g_pt_used = 0u;
    uint32_t used = 0u;
    int valid = pt_read_region(g_pt_old, PT_V2_FLASH_OFF, PT_V2_BYTES, PT_V2_MAGIC, from_flash, &used);
    if (!valid) {
        /* Valid empty v2 header already exists? (We checked above; only fall back to legacy v1
         * when v2 is absent or corrupt.) */
        valid = pt_read_region(g_pt_old, PT_FLASH_OFF, PT_SECTOR_BYTES, PT_MAGIC, from_flash, &used);
    }
    if (!valid) return;
    const uint8_t *recs = g_pt_old + sizeof(pt_hdr_t);
    for (uint32_t off = 0u; off < used; off += PT_REC_HDR + recs[off + 3u]) {
        const uint8_t *r = recs + off;
        pt_put(r[0], r[1], r[2], r + PT_REC_HDR, r[3]);
    }
}

/* Appends record `r` to the image when it fits. */
COLD_TEXT static void pt_img_add(pt_hdr_t *h, const uint8_t *r) {
    uint32_t len = PT_REC_HDR + r[3];
    if (h->used + len > PT_SECTOR_RECS) return;
    memcpy(g_pt_img + sizeof(pt_hdr_t) + h->used, r, len);
    h->used = (uint16_t)(h->used + len);
    h->count++;
}

COLD_TEXT int pt_save_flash_bits(const uint32_t draft_bits[5]) {
    if (!g_pt) return 1;
    if ((!g_pt_boot_from_flash && !g_pt_install_finalize) || qspi_is_openrig_installed() != 1) return 0;
    int any_draft = 0;
    if (draft_bits) {
        for (int i = 0; i < 5; i++) if (draft_bits[i]) any_draft = 1;
    }
    pt_hdr_t h = { PT_V2_MAGIC, 0u, 0u, 0u };
    /* Slots with unsaved edits keep what flash holds for them (as the preset pool does).
     * On first save before v2 exists, fall back to legacy v1 sector for draft slots so
     * migrated draft slots never lose their committed per-type records. */
    uint32_t old_used = 0u;
    if (any_draft) {
        if (!pt_read_region(g_pt_old, PT_V2_FLASH_OFF, PT_V2_BYTES, PT_V2_MAGIC, 0, &old_used)) {
            (void)pt_read_region(g_pt_old, PT_FLASH_OFF, PT_SECTOR_BYTES, PT_MAGIC, 0, &old_used);
        }
    }
    const uint8_t *old = g_pt_old + sizeof(pt_hdr_t);
    /* Newest last everywhere: when it can't all fit, the oldest memory is what stays out. */
    uint32_t total = 0u;
    for (uint32_t off = 0u; off < g_pt_used; off += pt_rec_len(off)) {
        uint8_t s = g_pt[off];
        if (s < (uint8_t)DSP_NUM_SLOTS && !pt_draft_get(draft_bits, s)) total += pt_rec_len(off);
    }
    for (uint32_t off = 0u; off < old_used; off += PT_REC_HDR + old[off + 3u]) {
        if (pt_draft_get(draft_bits, old[off])) total += PT_REC_HDR + old[off + 3u];
    }
    uint32_t skip = (total > PT_SECTOR_RECS) ? total - PT_SECTOR_RECS : 0u;
    for (uint32_t off = 0u; off < old_used; off += PT_REC_HDR + old[off + 3u]) {
        const uint8_t *r = old + off;
        if (!pt_draft_get(draft_bits, r[0])) continue;
        if (skip > 0u) { skip = (skip > PT_REC_HDR + r[3]) ? skip - (PT_REC_HDR + r[3]) : 0u; continue; }
        pt_img_add(&h, r);
    }
    for (uint32_t off = 0u; off < g_pt_used; off += pt_rec_len(off)) {
        const uint8_t *r = g_pt + off;
        if (r[0] >= (uint8_t)DSP_NUM_SLOTS || pt_draft_get(draft_bits, r[0])) continue;
        if (skip > 0u) { skip = (skip > pt_rec_len(off)) ? skip - pt_rec_len(off) : 0u; continue; }
        pt_img_add(&h, r);
    }
    h.crc32 = pt_crc(&h, g_pt_img + sizeof(h));
    memcpy(g_pt_img, &h, sizeof(h));
    uint32_t total_bytes = (uint32_t)sizeof(h) + h.used;
    for (uint32_t off = 0u; off < total_bytes; off += PT_SECTOR_BYTES) {
        uint32_t chunk = total_bytes - off;
        if (chunk > PT_SECTOR_BYTES) chunk = PT_SECTOR_BYTES;
        if (!qspi_write_sector_verified(PT_V2_FLASH_OFF + off, g_pt_img + off, chunk)) return 0;
    }
    return 1;
}

COLD_TEXT int pt_save_flash(uint16_t draft_mask) {
    uint32_t bits[5] = { (uint32_t)draft_mask, 0u, 0u, 0u, 0u };
    return pt_save_flash_bits(bits);
}

/* ---- capture and apply ---- */

/* Blocks other than `block` whose effect is category `cat`. */
COLD_TEXT static uint32_t pt_count_cat(const dsp_state_t *st, uint8_t block, uint8_t cat, int rotary_only) {
    uint32_t n = 0u;
    for (uint8_t b = 0u; b < FX_NUM_BLOCKS; b++) {
        if (b == block || !pt_assignable(b)) continue;
        if (fx_effective_cat(b, st->fx[b].model) != cat) continue;
        if (rotary_only && fx_sub_model(st->fx[b].model) != PT_ROTARY_SUB) continue;
        n++;
    }
    return n;
}

COLD_TEXT static uint32_t pt_count_mod1_pool(const dsp_state_t *st, uint8_t block) {
    uint32_t n = 0u;
    for (uint8_t b = 0u; b < FX_NUM_BLOCKS; b++) {
        if (b == block || !pt_assignable(b)) continue;
        if (fx_effective_cat(b, st->fx[b].model) != FXCAT_MOD) continue;
        if (fx_sub_model(st->fx[b].model) >= FXMOD_MODERN_STEREO) continue;
        n++;
    }
    return n;
}

/* Settings shared by every block of a category (the delays' wet cuts, the EQs' cuts and bands...)
 * follow a type only while no other block of that category is in the preset. */
COLD_TEXT static int pt_owns_shared(const dsp_state_t *st, uint8_t block, uint8_t model) {
    if (!pt_assignable(block)) return 1;
    return pt_count_cat(st, block, fx_effective_cat(block, model), 0) == 0u;
}

/* The settings `block` plays now, as type `model`'s payload. */
COLD_TEXT static uint32_t pt_capture(const dsp_state_t *st, uint8_t block, uint8_t model, uint8_t *pl) {
    uint8_t mask = pt_sections(block, model);
    uint32_t n = 0u;
    pl[n++] = mask;
    for (int i = 0; i < 4; i++) pl[n++] = st->fx[block].p[i] & 0x7Fu;
    pl[n++] = st->tempo.div[block] & 0x7Fu;
    int delay = pt_assignable(block) && fx_effective_cat(block, model) == FXCAT_DELAY;
    if (mask & PT_SEC_WET) {
        pl[n++] = (delay ? st->fx_tone.dly_lo_cc : st->fx_tone.rev_lo_cc) & 0x7Fu;
        pl[n++] = (delay ? st->fx_tone.dly_hi_cc : st->fx_tone.rev_hi_cc) & 0x7Fu;
    }
    if (mask & PT_SEC_KILL)    pl[n++] = (st->fx_tone.flags & FX_TONE_FLAG_KILL_DRY) ? 1u : 0u;
    if (mask & PT_SEC_GATE_SC) pl[n++] = (st->fx_tone.flags & FX_TONE_FLAG_GATE_SC) ? 1u : 0u;
    if (mask & PT_SEC_EQ_CUTS) {
        pl[n++] = st->eq_cut.lo_cc & 0x7Fu;
        pl[n++] = st->eq_cut.hi_cc & 0x7Fu;
        pl[n++] = (uint8_t)((st->fx_tone.flags >> FX_TONE_EQ_LO_SLOPE_SH) & 0x0Fu);
    }
    if (mask & PT_SEC_EQ_BAND) {
        eq_ext_cfg_t eq;
        dsp_get_eq_ext(-1, (int)block, &eq);
        for (int i = 0; i < EQ_EXT_MAX_BANDS; i++) {
            pl[n++] = eq.bands[i].freq_cc & 0x7Fu;
            pl[n++] = eq.bands[i].gain_cc & 0x7Fu;
            pl[n++] = eq.bands[i].q_cc & 0x7Fu;
        }
        pl[n++] = eq.level_cc & 0x7Fu;
        pl[n++] = eq.flags & 0x7Fu;
    }
    if (mask & PT_SEC_CAB_MIC) {
        const cab_mic_cfg_t *m = &st->cab_mic[block == FX_CAB2 ? 1 : 0];
        const uint8_t b[12] = { m->mic1_type, m->mic1_pos, m->mic1_angle, m->mic1_dist, m->mic2_type, m->mic2_pos,
                                m->mic2_angle, m->mic2_dist, m->mic_blend, m->mic2_phase, m->room_mix, m->reserved };
        for (int i = 0; i < 12; i++) pl[n++] = b[i] & 0x7Fu;
    }
    return n;
}

/* Type `model`'s own defaults, as a payload. */
COLD_TEXT static uint32_t pt_defaults(uint8_t block, uint8_t model, uint8_t *pl) {
    const tt_info_t *t = pt_info(block, model);
    uint8_t mask = pt_sections(block, model);
    uint32_t n = 0u;
    pl[n++] = mask;
    for (int i = 0; i < 4; i++) pl[n++] = t ? t->p[i] : 0u;
    pl[n++] = TEMPO_FREE;
    if (mask & PT_SEC_WET)     { pl[n++] = 0u; pl[n++] = 127u; }
    if (mask & PT_SEC_KILL)    pl[n++] = 0u;
    if (mask & PT_SEC_GATE_SC) pl[n++] = 0u;
    if (mask & PT_SEC_EQ_CUTS) { pl[n++] = 0u; pl[n++] = 127u; pl[n++] = 0u; }
    if (mask & PT_SEC_EQ_BAND) { memcpy(pl + n, TT_EQ_START[t->eq], 32u); n += 32u; }
    if (mask & PT_SEC_CAB_MIC) {
        cab_mic_cfg_t m;
        cab_ir_default_mic(&m, block == FX_CAB2 ? 1 : 0);
        const uint8_t b[12] = { m.mic1_type, m.mic1_pos, m.mic1_angle, m.mic1_dist, m.mic2_type, m.mic2_pos,
                                m.mic2_angle, m.mic2_dist, m.mic_blend, m.mic2_phase, m.room_mix, m.reserved };
        for (int i = 0; i < 12; i++) pl[n++] = b[i] & 0x7Fu;
    }
    return n;
}

/* Puts payload `pl` live on `block`, now playing type `model`: its knobs and division, and the
 * sections the type owns (shared ones only while it's the only block of its category). */
COLD_TEXT static void pt_apply(dsp_state_t *st, uint8_t block, uint8_t model, const uint8_t *pl, uint32_t len) {
    if (len < 6u || (int)len != pt_payload_len(pl[0])) return;
    for (uint8_t i = 0u; i < 4u; i++) dsp_set_fx_param(block, i, pl[1u + i]);
    st->tempo.div[block] = tempo_div_valid(pl[5]);
    uint8_t own = pt_sections(block, model);
    if (!pt_owns_shared(st, block, model)) {
        own &= (uint8_t)(PT_SEC_CAB_MIC | (eqs_ready() ? PT_SEC_EQ_BAND : 0u)); /* cab mics and per-block EQ bands stay own */
    }
    fx_tone_cfg_t tone = st->fx_tone;
    int tone_changed = 0;
    int delay = pt_assignable(block) && fx_effective_cat(block, model) == FXCAT_DELAY;
    uint32_t n = 6u;
    for (uint8_t sec = 1u; sec < 0x40u; sec <<= 1) {
        if (!(pl[0] & sec)) continue;
        const uint8_t *v = pl + n;
        n += (uint32_t)pt_section_len(sec);
        if (!(own & sec)) continue;
        switch (sec) {
        case PT_SEC_WET:
            if (delay) { tone.dly_lo_cc = v[0]; tone.dly_hi_cc = v[1]; }
            else       { tone.rev_lo_cc = v[0]; tone.rev_hi_cc = v[1]; }
            tone_changed = 1;
            break;
        case PT_SEC_KILL:
            tone.flags = (uint8_t)((tone.flags & ~FX_TONE_FLAG_KILL_DRY) | (v[0] ? FX_TONE_FLAG_KILL_DRY : 0u));
            tone_changed = 1;
            break;
        case PT_SEC_GATE_SC:
            tone.flags = (uint8_t)((tone.flags & ~FX_TONE_FLAG_GATE_SC) | (v[0] ? FX_TONE_FLAG_GATE_SC : 0u));
            tone_changed = 1;
            break;
        case PT_SEC_EQ_CUTS:
            dsp_set_eq_cut(-1, v[0], v[1]);
            tone.flags = (uint8_t)((tone.flags & ~(0x0Fu << FX_TONE_EQ_LO_SLOPE_SH)) |
                                   ((v[2] & 0x0Fu) << FX_TONE_EQ_LO_SLOPE_SH));
            tone_changed = 1;
            break;
        case PT_SEC_EQ_BAND: {
            eq_ext_cfg_t eq;
            for (int i = 0; i < EQ_EXT_MAX_BANDS; i++) {
                eq.bands[i].freq_cc = v[i * 3] & 0x7Fu;
                eq.bands[i].gain_cc = v[i * 3 + 1] & 0x7Fu;
                eq.bands[i].q_cc    = v[i * 3 + 2] & 0x7Fu;
            }
            eq.level_cc = v[30] & 0x7Fu;
            eq.flags    = (uint8_t)((v[31] | EQ_FLAG_VALID) & 0x7Fu);
            dsp_set_eq_ext_block(-1, (int)block, &eq);
            break;
        }
        case PT_SEC_CAB_MIC: {
            cab_mic_cfg_t m;
            m.mic1_type  = v[0] & 7u;
            m.mic1_pos   = v[1] & 0x7Fu;
            m.mic1_angle = v[2] & 3u;
            m.mic1_dist  = v[3] & 0x7Fu;
            m.mic2_type  = v[4] & 0x0Fu;
            m.mic2_pos   = v[5] & 0x7Fu;
            m.mic2_angle = v[6] & 3u;
            m.mic2_dist  = v[7] & 0x7Fu;
            m.mic_blend  = v[8] & 0x7Fu;
            m.mic2_phase = v[9] & 1u;
            m.room_mix   = v[10] & 0x7Fu;
            m.reserved   = v[11] & 0x7Fu;
            dsp_set_cab_mic(block == FX_CAB2 ? 1 : 0, &m);
            break;
        }
        default:
            break;
        }
    }
    if (tone_changed) dsp_set_fx_tone(-1, &tone);
}

/* ---- the switch ---- */

COLD_TEXT int pt_switch_type(uint8_t block, uint8_t model, uint8_t flags, uint8_t *model_out) {
    dsp_state_t *st = dsp_state();
    if (block >= FX_NUM_BLOCKS) return PT_BAD;
    model &= 0x7Fu;
    uint8_t prev = st->fx[block].model;
    if (model_out) *model_out = prev;
    int assign = pt_assignable(block);
    if (!assign && model >= 17u) return PT_BAD;
    if (assign && (flags & PT_SW_CATEGORY) && g_pt) {
        /* An effect type for the slot: the type of it this block played last, if any. */
        uint8_t cat = fx_effective_cat(block, model);
        for (uint32_t off = 0u; off < g_pt_used; off += pt_rec_len(off)) {
            if (g_pt[off] == PT_SLOT_LIVE && g_pt[off + 1u] == block && fx_effective_cat(block, g_pt[off + 2u]) == cat) {
                model = g_pt[off + 2u];
            }
        }
    }
    uint8_t key_new = pt_key(block, model);
    uint8_t key_old = pt_key(block, prev);
    if (key_new == key_old) {
        if (model != prev) dsp_set_fx_model(block, model); /* a mode bit, or the same type spelled otherwise */
        if (model_out) *model_out = model;
        return PT_SAME;
    }
    if (assign) {
        const uint8_t cat = fx_effective_cat(block, key_new), was = fx_effective_cat(block, key_old);
        const uint8_t sub_new = (uint8_t)(key_new & 7u);
        int limited = cat == FXCAT_DELAY || cat == FXCAT_REVERB || cat == FXCAT_PITCH;
        if (limited && was != cat && pt_count_cat(st, block, cat, 0) >= PT_CAT_LIMIT) return PT_LIMIT;
        if (cat == FXCAT_MOD && sub_new < FXMOD_MODERN_STEREO && pt_count_mod1_pool(st, block) >= PT_CAT_LIMIT) {
            if (flags & PT_SW_CATEGORY) {
                model = (fx_default_cat(block) == FXCAT_MOD)
                    ? (uint8_t)FXMOD_MODERN_STEREO
                    : (uint8_t)((FXCAT_MOD << 3) | FXMOD_MODERN_STEREO);
                key_new = pt_key(block, model);
                if (key_new == key_old) {
                    if (model != prev) dsp_set_fx_model(block, model);
                    if (model_out) *model_out = model;
                    return PT_SAME;
                }
            } else {
                return PT_LIMIT;
            }
        }
        if (cat == FXCAT_MOD2 && sub_new == PT_ROTARY_SUB && pt_count_cat(st, block, FXCAT_MOD2, 1) >= PT_ROTARY_LIMIT) {
            return PT_ROTARY;
        }
        /* Audio Freeze switched to Momentary lets go of a latched drone (as the app did). */
        if (cat == FXCAT_FREEZE && (key_new & 1u) && freeze_is_active()) freeze_set_trigger(0);
    }

    /* Remember the type it played, then bring in the new one's memory or its defaults. */
    uint8_t pl[PT_PAYLOAD_MAX];
    uint32_t n = pt_capture(st, block, prev, pl);
    if (pt_info(block, prev)) pt_put(PT_SLOT_LIVE, block, key_old, pl, n);
    dsp_set_fx_model(block, model);
    const tt_info_t *t = pt_info(block, model);
    int at = g_pt ? pt_find(PT_SLOT_LIVE, block, key_new) : -1;
    if (at >= 0) {
        n = g_pt[at + 3];
        memcpy(pl, g_pt + at + PT_REC_HDR, n);
        pt_del((uint32_t)at); /* it plays now: the preset holds it */
        pt_apply(st, block, model, pl, n);
    } else if (t && (t->flags & TT_KNOWN)) {
        n = pt_defaults(block, model, pl);
        pt_apply(st, block, model, pl, n);
    } /* a type the table doesn't know keeps the knobs it has */

    /* Cab 1 back on its long IR takes Cab 2's memory again, so Cab 2 goes off. */
    if (block == FX_CAB1 && model == CAB_MODEL_CUSTOM && prev != CAB_MODEL_CUSTOM && st->cab1_ir_long &&
        st->fx[FX_CAB2].enabled) {
        dsp_set_fx_enable(FX_CAB2, 0u);
    }
    (void)dsp_tempo_apply();
    if (model_out) *model_out = model;
    return PT_OK;
}

COLD_TEXT int pt_plays_type(uint8_t block, uint8_t model) {
    if (block >= FX_NUM_BLOCKS) return -1;
    return pt_key(block, dsp_state()->fx[block].model) == pt_key(block, model & 0x7Fu);
}

/* ---- SysEx ---- */

COLD_TEXT int pt_count(uint8_t tag) {
    int n = 0;
    if (!g_pt) return 0;
    for (uint32_t off = 0u; off < g_pt_used; off += pt_rec_len(off)) {
        if (g_pt[off] == tag) n++;
    }
    return n;
}

COLD_TEXT int pt_wire_get(uint8_t tag, int *cursor, uint8_t *out, int max) {
    if (!g_pt) return 0;
    int idx = 0, w = 0;
    for (uint32_t off = 0u; off < g_pt_used; off += pt_rec_len(off)) {
        if (g_pt[off] != tag) continue;
        if (idx++ < *cursor) continue;
        int len = (int)pt_rec_len(off) - 1;
        if (w + len > max) break;
        memcpy(out + w, g_pt + off + 1u, (size_t)len);
        w += len;
        (*cursor)++;
    }
    return w;
}

COLD_TEXT int pt_wire_put(uint8_t tag, int first, const uint8_t *in, int len) {
    if (!g_pt) return 0;
    if (first) pt_del_tag(tag);
    int ok = 1;
    int off = 0;
    while (off + 3 <= len) {
        uint8_t block = in[off], key = in[off + 1], n = in[off + 2];
        if (off + 3 + n > len) { ok = 0; break; }
        const uint8_t *pl = in + off + 3;
        int good = block < FX_NUM_BLOCKS && n <= PT_PAYLOAD_MAX && n >= 6u && pt_payload_len(pl[0]) == (int)n;
        for (int i = 0; good && i < n; i++) good = pl[i] < 0x80u;
        if (good) pt_put(tag, block, key & 0x7Fu, pl, n);
        else ok = 0;
        off += 3 + n;
    }
    return ok && off == len;
}
