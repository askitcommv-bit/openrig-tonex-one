/* Per-Preset Envelope / Level Trigger (v1.4.4).
 * All functions live in COLD_TEXT (SDRAM): 0 B OCRAM / 0 B ITCM. */
#include "env_trig.h"
#include "fx.h"
#include "dsp_math.h"

static float    g_env        __attribute__((section(".dtcm")));
static float    g_s_gate     __attribute__((section(".dtcm")));
static float    g_s_env      __attribute__((section(".dtcm")));
static uint32_t g_hold_cnt   __attribute__((section(".dtcm")));
static uint32_t g_rearm_cnt  __attribute__((section(".dtcm")));
static uint8_t  g_latched    __attribute__((section(".dtcm")));
static uint8_t  g_armed = 1u;
static uint8_t  g_gate_open  __attribute__((section(".dtcm")));
static uint8_t  g_meter_hold __attribute__((section(".dtcm")));

static inline float et_abs(float x) {
    return (x < 0.0f) ? -x : x;
}

COLD_TEXT void env_trig_sanitize(env_trig_cfg_t *c) {
    if (!c) return;
    c->flags &= 0x0Fu;
    c->target_kind = (c->target_kind <= 2u) ? c->target_kind : 0u;
    c->target_blk = (c->target_blk < FX_NUM_BLOCKS) ? c->target_blk : 0u;
    c->target_param &= 0x03u;
    c->thresh_cc &= 0x7Fu;
    c->sens_cc &= 0x7Fu;
    c->attack_cc &= 0x7Fu;
    c->release_cc &= 0x7Fu;
    c->min_cc &= 0x7Fu;
    c->max_cc &= 0x7Fu;
    c->rsv = 0u;
}

COLD_TEXT void env_trig_reset(void) {
    g_env = 0.0f;
    g_s_gate = 0.0f;
    g_s_env = 0.0f;
    g_hold_cnt = 0u;
    g_rearm_cnt = 0u;
    g_latched = 0u;
    g_armed = 1u;
    g_gate_open = 0u;
    g_meter_hold = 0u;
}

COLD_TEXT void env_trig_process_block(const env_trig_cfg_t *cfg, const float key[DSP_MAX_BLOCK_SIZE], env_trig_out_t *out) {
    if (!out) return;
    out->mod_val_f = 0.0f;
    out->mod_cc = 0u;
    out->active = 0u;
    out->enabled = 0u;
    if (!cfg || !key || !(cfg->flags & ENV_FLAG_ENABLED)) {
        for (int i = 0; i < DSP_BLOCK_SIZE; i++) {
            out->gate_env[i] = 0.0f;
            out->mod_env[i] = 0.0f;
        }
        return;
    }

    const uint8_t flags = cfg->flags & 0x0Fu;
    const int invert = (flags & ENV_FLAG_INVERT) != 0u;
    const float thresh_db = -60.0f + (float)(cfg->thresh_cc & 0x7Fu) * (60.0f / 127.0f);
    const float atk_ms = fast_exp2((float)(cfg->attack_cc & 0x7Fu) * (7.965784f / 127.0f));
    const float atk_c = 1.0f / (1.0f + atk_ms * 48.0f);
    const float rel_ms = 20.0f * fast_exp2((float)(cfg->release_cc & 0x7Fu) * (6.643856f / 127.0f));
    const float rel_c = 1.0f / (1.0f + rel_ms * 48.0f);

    float env = g_env;
    out->enabled = 1u;

    if (cfg->target_kind == ENV_TGT_BLOCK_ENABLE) {
        const int latch = (flags & ENV_FLAG_LATCH) != 0u;
        const uint32_t hold_n = (uint32_t)((float)(cfg->sens_cc & 0x7Fu) * (24000.0f / 127.0f));
        float sg = g_s_gate;
        uint32_t hc = g_hold_cnt;
        uint32_t rc = g_rearm_cnt;
        uint8_t latched = g_latched;
        uint8_t armed = g_armed;
        uint8_t open = g_gate_open;
        float max_g = 0.0f;

        for (int i = 0; i < DSP_BLOCK_SIZE; i++) {
            float pk = et_abs(key[i]);
            env += ((pk > env) ? 0.35f : 0.002f) * (pk - env);
            float env_db = 6.0206f * fast_log2(env + 1e-6f);

            float tgt;
            if (latch) {
                if (armed && env_db >= thresh_db) {
                    latched ^= 1u;
                    armed = 0u;
                    rc = 0u;
                } else if (env_db < thresh_db - 6.0f) {
                    if (++rc >= 2880u) armed = 1u;
                } else {
                    rc = 0u;
                }
                tgt = latched ? 1.0f : 0.0f;
            } else {
                if (env_db >= thresh_db) {
                    open = 1u;
                    hc = hold_n;
                } else if (hc > 0u) {
                    hc--;
                } else if (env_db < thresh_db - 4.0f) {
                    open = 0u;
                }
                tgt = open ? 1.0f : 0.0f;
            }

            float c = (tgt > sg) ? atk_c : rel_c;
            float next = sg + c * (tgt - sg);
            if (next == sg || (tgt == 1.0f && next > 1.0f - 5e-4f)) next = tgt;
            else if (tgt == 0.0f && next < 5e-4f) next = 0.0f;
            sg = next;

            float g = invert ? (1.0f - sg) : sg;
            out->gate_env[i] = g;
            out->mod_env[i] = 0.0f;
            if (g > max_g) max_g = g;
        }

        g_s_gate = sg;
        g_hold_cnt = hc;
        g_rearm_cnt = rc;
        g_latched = latched;
        g_armed = armed;
        g_gate_open = open;
        out->active = (max_g > 0.001f) ? 1u : 0u;
        uint8_t m = (uint8_t)(max_g * 127.0f + 0.5f);
        if (m > 127u) m = 127u;
        if (m > g_meter_hold) g_meter_hold = m;
    } else {
        const float range_db = 6.0f + (float)(cfg->sens_cc & 0x7Fu) * (30.0f / 127.0f);
        const float inv_range = 1.0f / range_db;
        const float min_f = (float)(cfg->min_cc & 0x7Fu);
        const float span_f = (float)((int)(cfg->max_cc & 0x7Fu) - (int)(cfg->min_cc & 0x7Fu));
        float se = g_s_env;

        for (int i = 0; i < DSP_BLOCK_SIZE; i++) {
            float pk = et_abs(key[i]);
            env += ((pk > env) ? 0.35f : 0.002f) * (pk - env);
            float env_db = 6.0206f * fast_log2(env + 1e-6f);
            float raw_u = (env_db - thresh_db) * inv_range;
            if (raw_u < 0.0f) raw_u = 0.0f;
            else if (raw_u > 1.0f) raw_u = 1.0f;

            float c = (raw_u > se) ? atk_c : rel_c;
            float next = se + c * (raw_u - se);
            if (next == se || (raw_u == 1.0f && next > 1.0f - 5e-4f)) next = raw_u;
            else if (raw_u == 0.0f && next < 5e-4f) next = 0.0f;
            se = next;
            float ui = invert ? (1.0f - se) : se;
            float vi = min_f + ui * span_f;
            if (vi < 0.0f) vi = 0.0f;
            else if (vi > 127.0f) vi = 127.0f;
            out->gate_env[i] = 0.0f;
            out->mod_env[i] = vi;
        }

        g_s_env = se;
        float u = invert ? (1.0f - se) : se;
        float val = min_f + u * span_f;
        if (val < 0.0f) val = 0.0f;
        else if (val > 127.0f) val = 127.0f;
        out->mod_val_f = val;
        out->mod_cc = (uint8_t)(val + 0.5f);
        uint8_t m = (uint8_t)(u * 127.0f + 0.5f);
        if (m > 127u) m = 127u;
        if (m > g_meter_hold) g_meter_hold = m;
    }

    g_env = env;
}

COLD_TEXT uint8_t env_trig_take_meter_cc(void) {
    uint8_t m = g_meter_hold & 0x7Fu;
    g_meter_hold = 0u;
    return m;
}
