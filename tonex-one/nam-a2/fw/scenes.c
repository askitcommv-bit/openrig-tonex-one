/* Per-preset Scenes / Snapshots helpers (compiled once into .text.cold). */
#include <string.h>

#include "dsp.h"
#include "scenes.h"

COLD_TEXT void scene_name_sanitize(char dst[SCENE_NAME_LEN + 1u], const char *src, size_t max_in) {
    size_t i = 0u;
    if (src) {
        while (i < SCENE_NAME_LEN && i < max_in && src[i] != '\0') {
            uint8_t ch = (uint8_t)src[i];
            dst[i] = (ch >= 0x20u && ch <= 0x7Eu) ? (char)ch : ' ';
            i++;
        }
    }
    while (i > 0u && dst[i - 1u] == ' ') i--;
    while (i <= SCENE_NAME_LEN) dst[i++] = '\0';
}

COLD_TEXT void scene_pack_order(uint8_t out[SCENE_ORDER_PACKED], const uint8_t order[FX_NUM_BLOCKS]) {
    uint16_t mask = 0u;
    uint8_t clean[FX_NUM_BLOCKS];
    int ok = 1;
    for (int i = 0; i < FX_NUM_BLOCKS; i++) {
        uint8_t b = order[i];
        if (b >= FX_NUM_BLOCKS || (mask & (uint16_t)(1u << b))) { ok = 0; break; }
        mask |= (uint16_t)(1u << b);
        clean[i] = b;
    }
    if (!ok) {
        for (int i = 0; i < FX_NUM_BLOCKS; i++) clean[i] = (uint8_t)i;
    }
    for (int i = 0; i < (int)SCENE_ORDER_PACKED; i++) {
        out[i] = (uint8_t)((clean[i * 2] & 0x0Fu) | ((clean[i * 2 + 1] & 0x0Fu) << 4));
    }
}

COLD_TEXT void scene_unpack_order(uint8_t order[FX_NUM_BLOCKS], const uint8_t in[SCENE_ORDER_PACKED]) {
    uint16_t mask = 0u;
    int ok = 1;
    for (int i = 0; i < (int)SCENE_ORDER_PACKED; i++) {
        uint8_t a = in[i] & 0x0Fu;
        uint8_t b = (in[i] >> 4) & 0x0Fu;
        if (a >= FX_NUM_BLOCKS || b >= FX_NUM_BLOCKS || a == b ||
            (mask & (uint16_t)(1u << a)) || (mask & (uint16_t)(1u << b))) {
            ok = 0;
            break;
        }
        mask |= (uint16_t)((1u << a) | (1u << b));
        order[i * 2]     = a;
        order[i * 2 + 1] = b;
    }
    if (!ok) {
        for (int i = 0; i < FX_NUM_BLOCKS; i++) order[i] = (uint8_t)i;
    }
}

COLD_TEXT void scene_pack_lanes(uint8_t out[SCENE_LANE_PACKED], const uint8_t lanes[FX_NUM_BLOCKS]) {
    memset(out, 0, SCENE_LANE_PACKED);
    for (int i = 0; i < FX_NUM_BLOCKS; i++) {
        out[i >> 2] |= (uint8_t)((lanes[i] & 0x03u) << ((i & 3) * 2));
    }
}

COLD_TEXT void scene_unpack_lanes(uint8_t lanes[FX_NUM_BLOCKS], const uint8_t in[SCENE_LANE_PACKED]) {
    for (int i = 0; i < FX_NUM_BLOCKS; i++) {
        lanes[i] = (uint8_t)((in[i >> 2] >> ((i & 3) * 2)) & 0x03u);
    }
}

COLD_TEXT void scene_pack_tempo(uint8_t out[SCENE_TEMPO_PACKED], const tempo_cfg_t *t) {
    for (int i = 0; i < (int)SCENE_TEMPO_PACKED; i++) {
        uint8_t a = tempo_div_valid(t->div[i * 2]) & 0x0Fu;
        uint8_t b = tempo_div_valid(t->div[i * 2 + 1]) & 0x0Fu;
        out[i] = (uint8_t)(a | (b << 4));
    }
}

COLD_TEXT void scene_unpack_tempo(tempo_cfg_t *t, const uint8_t in[SCENE_TEMPO_PACKED]) {
    memset(t, 0, sizeof(*t));
    t->magic = TEMPO_CFG_MAGIC;
    for (int i = 0; i < (int)SCENE_TEMPO_PACKED; i++) {
        t->div[i * 2]     = tempo_div_valid(in[i] & 0x0Fu);
        t->div[i * 2 + 1] = tempo_div_valid((in[i] >> 4) & 0x0Fu);
    }
}

COLD_TEXT static void u7_mask(uint8_t *p, size_t n) {
    for (size_t i = 0u; i < n; i++) p[i] &= 0x7Fu;
}

COLD_TEXT void scene_snap_sanitize(scene_snap_t *s) {
    if (!s) return;
    char clean_name[SCENE_NAME_LEN + 1u];
    scene_name_sanitize(clean_name, s->name, SCENE_NAME_LEN);
    memcpy(s->name, clean_name, sizeof(clean_name));
    u7_mask((uint8_t *)s->fx, sizeof(s->fx) + sizeof(s->fx_out_vol) + sizeof(s->fx_ext_p));
    for (int i = 0; i < FX_NUM_BLOCKS; i++) {
        s->fx[i].enabled = s->fx[i].enabled ? 1u : 0u;
    }
    uint8_t ord[FX_NUM_BLOCKS];
    scene_unpack_order(ord, s->order_packed);
    scene_pack_order(s->order_packed, ord);
    s->lane_packed[SCENE_LANE_PACKED - 1u] &= 0x0Fu;
    tempo_cfg_t tmp;
    scene_unpack_tempo(&tmp, s->tempo_packed);
    scene_pack_tempo(s->tempo_packed, &tmp);
    u7_mask((uint8_t *)s->cab_mic,
            sizeof(s->cab_mic) + sizeof(s->split) + sizeof(s->fx_tone) + sizeof(s->eq_cut) + 5u);
    s->split.enabled    = s->split.enabled ? 1u : 0u;
    s->split.split_type &= 1u;
    s->split.flags      &= 1u;
    s->fx_tone.magic    = FX_TONE_MAGIC;
    s->eq_cut.magic     = EQ_CUT_MAGIC;
    s->eq_cut.reserved  = 0u;
    s->fx[FX_NAM1].p[0] = s->gain_cc;
    s->fx[FX_EQ].p[0]   = s->bass_cc;
    s->fx[FX_EQ].p[1]   = s->mid_cc;
    s->fx[FX_EQ].p[2]   = s->treble_cc;
    s->rev_ext &= 0x0Fu;
    if ((s->eq_ext.flags & EQ_FLAG_VALID) == 0u) {
        fx_eq_ext_default(&s->eq_ext);
    } else {
        u7_mask((uint8_t *)&s->eq_ext, sizeof(s->eq_ext));
        s->eq_ext.flags |= EQ_FLAG_VALID;
    }
    memset(s->rsv, 0, sizeof(s->rsv));
}

COLD_TEXT uint32_t scene_pack_7bit(const uint8_t *raw, uint32_t raw_len, uint8_t *wire) {
    uint32_t wi = 0u;
    for (uint32_t i = 0u; i < raw_len; i += 7u) {
        uint32_t rem = raw_len - i;
        uint32_t cnt = (rem < 7u) ? rem : 7u;
        uint8_t msb = 0u;
        for (uint32_t k = 0u; k < cnt; k++) {
            if (raw[i + k] & 0x80u) msb |= (uint8_t)(1u << k);
            wire[wi + 1u + k] = raw[i + k] & 0x7Fu;
        }
        wire[wi] = msb;
        wi += 1u + cnt;
    }
    return wi;
}

COLD_TEXT int scene_unpack_7bit(const uint8_t *wire, uint32_t wire_len, uint8_t *raw, uint32_t raw_len) {
    uint32_t wi = 0u;
    for (uint32_t i = 0u; i < raw_len; i += 7u) {
        uint32_t rem = raw_len - i;
        uint32_t cnt = (rem < 7u) ? rem : 7u;
        if (wi + 1u + cnt > wire_len) return 0;
        uint8_t msb = wire[wi] & 0x7Fu;
        for (uint32_t k = 0u; k < cnt; k++) {
            raw[i + k] = (uint8_t)((wire[wi + 1u + k] & 0x7Fu) | (((msb >> k) & 1u) << 7));
        }
        wi += 1u + cnt;
    }
    return 1;
}
