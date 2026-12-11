#include <stdint.h>
#include <stddef.h>
#include "../deps/imxrt.h"
#include "board.h"
#include "sdram.h"
#include "cold.h"
#include "codec.h"
#include "usb_dev.h"
#include "usb_role.h"
#include "usb_uac2.h"
#include "ext_cfg.h"
#include "midi_map.h"
#include "param_sysex.h"
#include "controller_proto.h"
#include "fw_version.h"
#include "dsp.h"
#include "tuner.h"
#include "qspi_ro.h"
#include "autosave.h"
#include "looper.h"
#include "freeze.h"
#include "pedal_ui.h"
#include "tempo.h"
#include "ptype.h"
#include "spectrum.h"
#include "out_route.h"

extern uint32_t __itcm_start, __itcm_end, __itcm_lma;
extern uint32_t __data_start, __data_end, __data_lma;
extern uint32_t __bss_start, __bss_end;

/* Fast 32-bit word-aligned freestanding memcpy / memset / memcmp in ITCM (4x faster buffer ops!) */
__attribute__((section(".itcm")))
void *memcpy(void *dst, const void *src, size_t n) {
    uint8_t *d = (uint8_t *)dst;
    const uint8_t *s = (const uint8_t *)src;
    if ((((uintptr_t)d | (uintptr_t)s) & 3u) == 0u) {
        uint32_t *dw = (uint32_t *)d;
        const uint32_t *sw = (const uint32_t *)s;
        while (n >= 4u) { *dw++ = *sw++; n -= 4u; }
        d = (uint8_t *)dw;
        s = (const uint8_t *)sw;
    }
    while (n--) *d++ = *s++;
    return dst;
}

__attribute__((section(".itcm")))
void *memset(void *dst, int c, size_t n) {
    uint8_t *d = (uint8_t *)dst;
    uint8_t b = (uint8_t)c;
    if (((uintptr_t)d & 3u) == 0u && n >= 4u) {
        uint32_t w = (uint32_t)b;
        w |= (w << 8);
        w |= (w << 16);
        uint32_t *dw = (uint32_t *)d;
        while (n >= 4u) { *dw++ = w; n -= 4u; }
        d = (uint8_t *)dw;
    }
    while (n--) *d++ = b;
    return dst;
}

int memcmp(const void *a, const void *b, size_t n) {
    const uint8_t *p = (const uint8_t *)a, *q = (const uint8_t *)b;
    while (n--) {
        if (*p != *q) return (int)*p - (int)*q;
        p++; q++;
    }
    return 0;
}

/* SysEx reassembly & capture upload staging buffer (in DTCM) */
static uint8_t  g_sysex_buf[320] __attribute__((section(".dtcm")));
static int      g_sysex_len = 0;
static int      g_in_sysex  = 0;
static int      g_sysex_ovf = 0;

static uint8_t  g_ul_raw[DSP_A2LITE_WEIGHTS * 4] __attribute__((section(".usbdma"), aligned(4)));
static char     g_ul_name[24];
static uint8_t  g_ul_slot = 0;
static uint8_t  g_ul_nam_unit = 0; /* 0 = NAM 1 (Amp), 1 = NAM 2 (Pedal / 2nd Amp) */
static uint32_t g_ul_bytes_written = 0;

/* Verified QSPI flash writer staging buffer (in .usbdma to preserve DTCM stack headroom) */
static uint8_t  g_fw_sec_buf[4096] __attribute__((section(".usbdma"), aligned(4)));
static uint8_t  g_fw_unlocked = 0u;
static uint32_t g_fw_start = 0u;
static uint32_t g_fw_total = 0u;
static uint32_t g_fw_done_bytes = 0u;

/* Saved FlexSPI1A SD_B1_10/11 mux/pad state to coexist cleanly with AK4619VN bit-banged I2C */
static uint32_t g_qspi_mux10 = 0u, g_qspi_pad10 = 0u;
static uint32_t g_qspi_mux11 = 0u, g_qspi_pad11 = 0u;
static uint8_t  g_qspi_pins_saved = 0u;

/* The MIDI map (midi_map.h): the only way a controller reaches the pedal's functions (v1.3.46). */

static midi_map_entry_t g_midi_map[MIDI_MAP_MAX] __attribute__((section(".dtcm")));
static uint8_t          g_midi_map_count = 0u;

/* Per mapping: LED feedback to a controller plugged into the pedal (v1.3.0). Index-aligned with
 * g_midi_map. When the mapped function is on (the preset is active, the effect is on...), the
 * controller gets the mapping's note / CC back with value `on`, otherwise `off` (pad colours on
 * boards like the APC mini). Stored after the header in the header flash sector (see persist). */
#define MM_FB_SEND    0x01u /* send LED feedback for this mapping */
#define MM_FB_LEARNED 0x02u /* made on the pedal (ALT + controller button) */
typedef struct {
    uint8_t flags, on, off;
} midi_fb_t;
static midi_fb_t g_midi_fb[MIDI_MAP_MAX];
static void controller_feedback_invalidate(void);

static uint8_t  g_silent_active_dirty = 0u; /* Set if silent upload changed weights on active_slot; applied once on cmd 0x35 */

/* Latched GPIO transition tracker (eliminates timing race when catching button presses!) */
static uint32_t g_gpio_prev[5];
static uint32_t g_gpio_xor_latch[5];
static uint8_t  g_gpio_latch_init = 0;

/* LED override: when active, control loop uses this color instead of normal logic.
 * volatile because modified in USB SysEx handler, read in main loop. */
static volatile uint8_t  g_led_override_color = 7;  /* palette index (0-7) */
static volatile uint16_t g_led_override_ticks = 0;  /* countdown in 10ms ticks */
static volatile uint8_t  g_led_override_active = 0; /* 1 = override on, 0 = normal */

/* The main loop's 100 Hz tick, for handlers outside it (looper double taps). */
static volatile uint32_t g_ui_tick;

static inline uint8_t f_to_cc(float v) {
    if (v <= 0.0f) return 0u;
    if (v >= 1.0f) return 127u;
    return (uint8_t)(v * 127.0f + 0.5f);
}

static inline float cc_to_f(uint8_t v) {
    return (float)(v & 0x7Fu) * (1.0f / 127.0f);
}

/* The USB host's session (controller_proto.h): its role (none / controller / editor), the streams
 * it subscribed to and the block records it last heard. Ends at a USB reset, unplug or suspend. */
static proto_session_t g_proto;

/* A change made on the pedal, for the USB host (param_sysex.h). Before v1.3.46: CC <param> on
 * channel 1. Parameters can move block settings too (Gain, Bass..), so block reports follow. */
static void send_param_report(uint8_t param, uint8_t val) {
    uint8_t msg[PARAM_REPORT_LEN];
    param_report_sysex(msg, param, val);
    usb_midi_send_sysex(msg, sizeof(msg));
    g_proto.blocks_dirty = 1u;
}

/* The preset selected on the pedal, for the USB host. Before v1.3.46: Program Change <slot>. */
COLD_TEXT static void send_slot_report(uint8_t slot) {
    uint8_t msg[SLOT_REPORT_LEN];
    slot_report_sysex(msg, slot);
    usb_midi_send_sysex(msg, sizeof(msg));
}

COLD_TEXT static void apply_param(uint8_t param, uint8_t val);
COLD_TEXT static void apply_route_param(uint8_t param, uint8_t val);
/* Out of line in SDRAM: on-chip code space is full (v1.3.51). */
COLD_TEXT static uint8_t route_legacy_cold(void) {
    return out_route_legacy_view(dsp_state()->route_mode, dsp_state()->out_hp_g);
}
COLD_TEXT static uint8_t route_wire7_cold(uint8_t b) { return out_route_to_wire7(b); }
COLD_TEXT static uint8_t route_from_wire7_cold(uint8_t w) { return out_route_from_wire7(w); }
COLD_TEXT static void dispatch_midi_map(const midi_map_msg_t *m);

/* Fast IEEE-754 log2 -> 0..127 dB meter (-63.5 dB .. 0.0 dB, 0.5 dB/step) */
COLD_TEXT static uint8_t peak_to_db7(float pk) {
    if (pk <= 0.00067f) return 0u;
    if (pk >= 1.0f) return 127u;
    union { float f; uint32_t u; } v = { pk };
    int exp = (int)((v.u >> 23) & 0xFFu) - 127;
    float frac = (float)(v.u & 0x7FFFFFu) * (1.0f / 8388608.0f);
    float db = ((float)exp + frac) * 6.0206f;
    int s = (int)((db + 63.5f) * 2.0f + 0.5f);
    if (s < 0) s = 0;
    if (s > 127) s = 127;
    return (uint8_t)s;
}

/* 0x42: F0 7D 4E 32 42 <in> <out> [v1.3.8+, per assignable slot in fx_slot_index order:
 *       <comp gain x 10: 64 + 2 dB> <comp in x 10> <comp out x 10>] [v1.3.36+: <loop pk x 3>]
 *       [v1.3.59+: <block out pk x 14, FX_* index order>] [v1.3.60+: <out lim GR: 0.5 dB/step>] F7 */
COLD_TEXT static void send_meters_sysex(void) {
    float pk_in = 0.0f, pk_out = 0.0f;
    float c_in[FX_ASSIGNABLE_SLOTS], c_out[FX_ASSIGNABLE_SLOTS];
    float lp[3];
    float bp[FX_NUM_BLOCKS];
    dsp_take_peaks(&pk_in, &pk_out);
    looper_take_peaks(lp);
    dsp_take_block_peaks(bp);
    float lim_min_g = dsp_take_out_lim_min_g();
    uint8_t msg[8 + 3u * FX_ASSIGNABLE_SLOTS + 3u + FX_NUM_BLOCKS + 1u] = {
        0xF0, 0x7D, 0x4E, 0x32, 0x42, peak_to_db7(pk_in), peak_to_db7(pk_out)
    };
    fx_take_comp_meters(&msg[7], c_in, c_out);
    for (unsigned i = 0; i < FX_ASSIGNABLE_SLOTS; i++) {
        msg[7u + FX_ASSIGNABLE_SLOTS + i]      = peak_to_db7(c_in[i]);
        msg[7u + 2u * FX_ASSIGNABLE_SLOTS + i] = peak_to_db7(c_out[i]);
    }
    for (unsigned i = 0; i < 3u; i++) {
        msg[7u + 3u * FX_ASSIGNABLE_SLOTS + i] = peak_to_db7(lp[i]);
    }
    for (unsigned i = 0; i < FX_NUM_BLOCKS; i++) {
        msg[7u + 3u * FX_ASSIGNABLE_SLOTS + 3u + i] = peak_to_db7(bp[i]);
    }
    msg[7u + 3u * FX_ASSIGNABLE_SLOTS + 3u + FX_NUM_BLOCKS] =
        (uint8_t)(127u - peak_to_db7(lim_min_g));
    msg[sizeof(msg) - 1u] = 0xF7;
    usb_midi_send_sysex(msg, sizeof(msg));
}

/* 0x49 TUNER: to the editor, or to a host that subscribed to the tuner (controller_proto.h). */
COLD_TEXT static void send_tuner_sysex(void) {
    if (!proto_stream_on(&g_proto, PROTO_STREAM_TUNER)) return;
    const tuner_state_t *ts = tuner_state();
    int c64 = (int)ts->cents + 64;
    if (c64 < 0) c64 = 0;
    if (c64 > 127) c64 = 127;
    uint8_t msg[10] = {
        0xF0, 0x7D, 0x4E, 0x32, 0x49,
        ts->active & 1u,
        ts->midi_note & 0x7Fu,
        (uint8_t)c64,
        ts->locked & 1u,
        0xF7
    };
    usb_midi_send_sysex(msg, sizeof(msg));
}

/* 1 when this firmware was started from flash (it is the installed one), 0 when loaded into RAM. */
static uint8_t g_booted_from_flash = 0u;

COLD_TEXT static void send_ping_reply(void) {
    dsp_state_t *st = dsp_state();
    uint16_t mask = dsp_valid_slot_mask();
    uint8_t cpu_pct = (uint8_t)((st->cpu_pct_x10 + 5u) / 10u);
    if (cpu_pct > 127u) cpu_pct = 127u;
    uint8_t msg[24] = {
        0xF0, 0x7D, 0x4E, 0x32, 0x41,
        FW_VERSION_MAJOR, FW_VERSION_MINOR,    /* firmware v1.3 (unified with OpenRig version; patch in byte 21) */
        DSP_NUM_SLOTS,
        st->active_slot & 0x7Fu,
        cpu_pct,
        (uint8_t)(mask & 0x7Fu),
        (uint8_t)((mask >> 7) & 0x7Fu),
        (uint8_t)((mask >> 14) & 0x03u),
        f_to_cc(st->gain),
        f_to_cc(st->bass),
        f_to_cc(st->mid),
        f_to_cc(st->treble),
        f_to_cc(st->volume),
        st->bypass & 1u,
        route_legacy_cold(), /* v1.3.51: older apps read 0/1 */
        st->color_idx & 7u,
        FW_VERSION_PATCH,                      /* patch (fw_version.h): 46 -> v1.3.46 delay lines cleared at start-up (no power-on noise); see CHANGELOG */
        g_booted_from_flash,                   /* v1.2.13+: 1 = started from flash (installed), 0 = RAM */
        0xF7
    };
    usb_midi_send_sysex(msg, sizeof(msg));
}

/* 0x62: F0 7D 4E 32 62 <on> <auto-saved mask lo7 mid7 hi2> <writable: 1 = installed firmware> F7 */
COLD_TEXT static void send_mtap_state(uint8_t target);

/* MTAP_SET payload -> live preset or slot, then MTAP_STATE back. */
COLD_TEXT static void mtap_sysex_set(const uint8_t *p) {
    uint8_t target = p[0] & 0x7Fu;
    mtap_unit_t u;
    u.block = p[2] & 0x7Fu;
    u.flags = p[3] & 0x7Fu;
    for (uint32_t t = 0; t < MTAP_TAPS; t++) {
        const uint8_t *q = &p[4u + t * 5u];
        u.tap[t].time_hi = q[0] & 0x7Fu; u.tap[t].time_lo = q[1] & 0x7Fu;
        u.tap[t].fb_cc = q[2] & 0x7Fu; u.tap[t].pan_cc = q[3] & 0x7Fu; u.tap[t].lvl_cc = q[4] & 0x7Fu;
    }
    dsp_set_mtap((target < DSP_NUM_SLOTS) ? (int)target : -1, p[1] & 1u, &u);
    send_mtap_state(target);
}

/* <1 = stored> 2 x (<block> <flags> 4 x <t_hi t_lo fb pan lvl>): 1 + 2 x MTAP_UNIT_WIRE bytes */
COLD_TEXT static int mtap_to_wire(const mtap_cfg_t *c, uint8_t *w) {
    int n = 0;
    w[n++] = (c->magic == MTAP_MAGIC) ? 1u : 0u;
    for (uint32_t k = 0; k < FX_TIME_INSTANCES; k++) {
        const mtap_unit_t *u = &c->u[k];
        w[n++] = u->block & 0x7Fu;
        w[n++] = u->flags & 0x7Fu;
        for (uint32_t t = 0; t < MTAP_TAPS; t++) {
            w[n++] = u->tap[t].time_hi & 0x7Fu; w[n++] = u->tap[t].time_lo & 0x7Fu;
            w[n++] = u->tap[t].fb_cc & 0x7Fu;   w[n++] = u->tap[t].pan_cc & 0x7Fu;
            w[n++] = u->tap[t].lvl_cc & 0x7Fu;
        }
    }
    return n;
}

/* MTAP_STATE 0x64: <slot|0x7F> then mtap_to_wire */
COLD_TEXT static void send_mtap_state(uint8_t target) {
    mtap_cfg_t c;
    dsp_get_mtap((target < DSP_NUM_SLOTS) ? (int)target : -1, &c);
    uint8_t r[7u + 1u + FX_TIME_INSTANCES * MTAP_UNIT_WIRE];
    uint32_t n = 0;
    r[n++] = 0xF0; r[n++] = 0x7D; r[n++] = 0x4E; r[n++] = 0x32; r[n++] = 0x64;
    r[n++] = target;
    n += (uint32_t)mtap_to_wire(&c, &r[n]);
    r[n++] = 0xF7;
    usb_midi_send_sysex(r, n);
}

static void send_autosave_state(void) {
    uint16_t m = autosave_saved_mask();
    uint8_t msg[11] = { 0xF0, 0x7D, 0x4E, 0x32, 0x62, (uint8_t)(autosave_enabled() ? 1u : 0u),
                        (uint8_t)(m & 0x7Fu), (uint8_t)((m >> 7) & 0x7Fu), (uint8_t)((m >> 14) & 0x03u),
                        g_booted_from_flash, 0xF7 };
    usb_midi_send_sysex(msg, sizeof(msg));
}

/* 1 while handling a message from a controller plugged into the pedal (vs. from the computer). */
static uint8_t g_midi_from_controller;

/* A message changed the active preset: an edit made on the pedal when it came from a controller. */
static void controller_edit(void) {
    if (g_midi_from_controller) autosave_note_edit(dsp_state()->active_slot);
}

/* The 0x73 state dump of `st` (the live preset, or a stored one through dsp_slot_view). With
 * `scalars`, the preset's Gain / Bass / Mid / Treble / Volume / colour / routing follow the dump. */
COLD_TEXT static void send_fx_state(const dsp_state_t *st, uint8_t opcode, int scalars);

/* The live preset's blocks changed (on the pedal, or as the editor asked): the editor gets the
 * private 0x73 dump; any other host gets BLOCK (0x71) records for what changed (proto_tick). */
static void send_fx_state_reply(void) {
    if (g_proto.role != PROTO_ROLE_EDITOR) {
        g_proto.blocks_dirty = 1u;
        return;
    }
    if (cold_code_ready()) send_fx_state(dsp_state(), 0x73u, 0); /* an editor session implies it */
}

/* TYPE_MEM (0x1B, v1.3.55): the per-type memory of a slot or of the live preset (`wire` 0x7F), in
 * parts: <slot|0x7F> <part> <more 0|1> then records <block> <key> <len> <payload> (ptype.h). */
COLD_TEXT static void send_type_mem(uint8_t wire) {
    uint8_t tag = (wire == PT_WIRE_LIVE) ? (uint8_t)PT_SLOT_LIVE : (uint8_t)(wire & 0x0Fu);
    int total = pt_count(tag), cursor = 0;
    uint8_t part = 0u;
    do {
        uint8_t r[8 + 240];
        int n = 0;
        r[n++] = 0xF0; r[n++] = 0x7D; r[n++] = 0x4E; r[n++] = 0x32; r[n++] = 0x1B;
        r[n++] = wire & 0x7Fu;
        r[n++] = part & 0x7Fu;
        int more_at = n++;
        int before = cursor;
        n += pt_wire_get(tag, &cursor, r + n, 240);
        r[more_at] = (cursor < total && cursor > before) ? 1u : 0u;
        r[n++] = 0xF7;
        usb_midi_send_sysex(r, n);
        if (cursor == before) break;
        part++;
    } while (cursor < total && part < 0x7Fu);
}

/* A block switched type (pedal MIDI map, or the editor through SET_BLOCK_TYPE): the editor gets
 * the preset's new state and the live per-type memory, other hosts their BLOCK records. */
COLD_TEXT static void type_switch_notify(int result) {
    if (result != PT_OK && result != PT_SAME) return;
    send_fx_state_reply();
    if (result == PT_OK && g_proto.role == PROTO_ROLE_EDITOR) send_type_mem(PT_WIRE_LIVE);
}

COLD_TEXT static void send_fx_state(const dsp_state_t *st, uint8_t opcode, int scalars) {
    /* v2.3 format: F0 7D 4E 32 73 <slot> <n1> <n2> <num_blocks=14> <order[14]> <14 * {en, model7, p0..p3}>
     *              <lanes[14]> <split_cfg[9]> <cab1_ir_ready> <cab2_ir_ready> <cab_mic0[12]> <cab_mic1[12]> <eq_ext[32]>
     *              <knob_map[12]> <eq_cut lo, hi> <cab1_ir_long> <knob_main[4]> [scalars[7]] F7
     *   knob_map since v1.2.10: {block, pidx} for Main Bass/Mid/Treble, ALT Bass/Mid/Treble
     *   eq_cut since v1.2.11: EQ block Low Cut (0 = off) / High Cut (127 = off), then cab1_ir_long
     *   knob_main since v1.3.10: {block, pidx} for Main knob (Main layer), Main knob (ALT layer)
 *   fx_tone[5] since v1.3.28
 *   mtap since v1.3.46: <1 = stored> 2 x (<block> <flags> 4 x <t_hi t_lo fb pan lvl>), before the scalars
 *   tempo since v1.3.52: <div[14]> (tempo.h TEMPO_*) <bpm_x10 hi7 lo7> (the pedal's BPM), before the scalars */
    uint8_t out[5 + 4 + FX_NUM_BLOCKS + FX_NUM_BLOCKS * 6 + FX_NUM_BLOCKS + 9 + 2 + 24 + 32 + KNOB_MAP_WIRE + 2 + 1 + 4 + 5
                + 1 + FX_TIME_INSTANCES * MTAP_UNIT_WIRE + FX_NUM_BLOCKS + 2 + 7 + 2];
    int k = 0;
    out[k++] = 0xF0; out[k++] = 0x7D; out[k++] = 0x4E; out[k++] = 0x32; out[k++] = opcode;
    out[k++] = st->active_slot & 0x0Fu;
    out[k++] = st->nam1_ready & 1u;
    out[k++] = st->nam2_ready & 1u;
    out[k++] = (uint8_t)FX_NUM_BLOCKS;
    for (int i = 0; i < FX_NUM_BLOCKS; i++) out[k++] = st->chain_order[i] & 0x0Fu;
    for (int i = 0; i < FX_NUM_BLOCKS; i++) {
        out[k++] = st->fx[i].enabled & 1u;
        out[k++] = st->fx[i].model & 0x7Fu;
        for (int j = 0; j < 4; j++) out[k++] = st->fx[i].p[j] & 0x7Fu;
    }
    for (int i = 0; i < FX_NUM_BLOCKS; i++) out[k++] = st->block_lane[i] & 3u;
    out[k++] = st->split.enabled    & 1u;
    out[k++] = st->split.split_type & 1u;
    out[k++] = st->split.xover_cc   & 0x7Fu;
    out[k++] = st->split.level_a    & 0x7Fu;
    out[k++] = st->split.level_b    & 0x7Fu;
    out[k++] = st->split.pan_a      & 0x7Fu;
    out[k++] = st->split.pan_b      & 0x7Fu;
    out[k++] = st->split.flags      & 0x7Fu;
    out[k++] = st->split.blend_cc   & 0x7Fu;
    out[k++] = st->cab1_ir_ready    & 1u;
    out[k++] = st->cab2_ir_ready    & 1u;
    for (int u = 0; u < 2; u++) {
        const cab_mic_cfg_t *m = &st->cab_mic[u];
        out[k++] = m->mic1_type  & 7u;
        out[k++] = m->mic1_pos   & 0x7Fu;
        out[k++] = m->mic1_angle & 3u;
        out[k++] = m->mic1_dist  & 0x7Fu;
        out[k++] = m->mic2_type  & 0x0Fu;
        out[k++] = m->mic2_pos   & 0x7Fu;
        out[k++] = m->mic2_angle & 3u;
        out[k++] = m->mic2_dist  & 0x7Fu;
        out[k++] = m->mic_blend  & 0x7Fu;
        out[k++] = m->mic2_phase & 1u;
        out[k++] = m->room_mix   & 0x7Fu;
        out[k++] = m->reserved   & 0x7Fu; /* bit0=mic1_mute, bit1=mic2_mute */
    }
    for (int i = 0; i < EQ_EXT_MAX_BANDS; i++) {
        out[k++] = st->eq_ext.bands[i].freq_cc & 0x7Fu;
        out[k++] = st->eq_ext.bands[i].gain_cc & 0x7Fu;
        out[k++] = st->eq_ext.bands[i].q_cc    & 0x7Fu;
    }
    out[k++] = st->eq_ext.level_cc & 0x7Fu;
    out[k++] = (st->eq_ext.flags | EQ_FLAG_VALID) & 0x7Fu;
    knob_map_to_wire(&st->knobs, &out[k]);
    k += (int)KNOB_MAP_WIRE;
    out[k++] = st->eq_cut.lo_cc & 0x7Fu;
    out[k++] = st->eq_cut.hi_cc & 0x7Fu;
    out[k++] = st->cab1_ir_long & 1u;
    knob_map_main_to_wire(&st->knobs, &out[k]);
    k += 4;
    out[k++] = st->fx_tone.dly_lo_cc & 0x7Fu;
    out[k++] = st->fx_tone.dly_hi_cc & 0x7Fu;
    out[k++] = st->fx_tone.rev_lo_cc & 0x7Fu;
    out[k++] = st->fx_tone.rev_hi_cc & 0x7Fu;
    out[k++] = st->fx_tone.flags     & 0x7Fu;
    k += mtap_to_wire(&st->mtap, &out[k]);
    for (int i = 0; i < FX_NUM_BLOCKS; i++) out[k++] = st->tempo.div[i] & 0x7Fu;
    out[k++] = (uint8_t)((st->bpm_x10 >> 7) & 0x7Fu);
    out[k++] = (uint8_t)(st->bpm_x10 & 0x7Fu);
    if (scalars) {
        out[k++] = f_to_cc(st->gain);
        out[k++] = f_to_cc(st->bass);
        out[k++] = f_to_cc(st->mid);
        out[k++] = f_to_cc(st->treble);
        out[k++] = f_to_cc(st->volume);
        out[k++] = st->color_idx & 7u;
        out[k++] = route_wire7_cold(st->route_mode);
    }
    out[k++] = 0xF7;
    usb_midi_send_sysex(out, k);
}

/* Mix-type settings: a knob on one of these also switches its block on (above ~2%) and off (at 0),
 * the way the built-in ALT Delay / Reverb mix knobs always have. */
static int fx_param_is_mix(uint8_t blk, uint8_t pidx) {
    uint8_t cat = fx_effective_cat(blk, dsp_state()->fx[blk].model);
    switch (cat) {
    case FXCAT_MOD: case FXCAT_MOD2: case FXCAT_DELAY: case FXCAT_REVERB: return pidx == 2u;
    case FXCAT_ACOUSTIC: return pidx == 0u;
    case FXCAT_FILTER: return pidx == 3u;
    default: return 0;
    }
}

/* Physical knob moved to `pos` (0..1) on the current layer (0=Bass, 1=Mid, 2=Treble, 3=Main):
 * drives the setting the active preset assigned to it, or the knob's built-in job (`fresh` = this
 * turn of the knob just started). */
COLD_TEXT static void apply_ext_knob(dsp_state_t *st, uint8_t pidx, uint8_t v, float pos) {
    switch (pidx) {
    case 0u: /* Master Volume */
        st->volume = pos;
        if (!st->vol_follow_knob) autosave_note_edit(st->active_slot);
        send_param_report(PARAM_VOLUME, v);
        codec_set_tx_volume(pos);
        break;
    case 1u: /* Input Trim */
        dsp_set_input_trim_cc(v);
        send_param_report(PARAM_INPUT_TRIM, v);
        break;
    case 2u: { /* Headphone Boost */
        st->hp_boost_cc = v;
        uint8_t steps = (uint8_t)(((uint32_t)v * 24u + 63u) / 127u);
        codec_set_hp_boost_steps(steps);
        send_param_report(PARAM_HP_BOOST, v);
        break;
    }
    case 3u: st->split.blend_cc = v; autosave_note_edit(st->active_slot); send_fx_state_reply(); break;
    case 4u: st->split.xover_cc = v; autosave_note_edit(st->active_slot); send_fx_state_reply(); break;
    case 5u: st->split.level_a  = v; autosave_note_edit(st->active_slot); send_fx_state_reply(); break;
    case 6u: st->split.level_b  = v; autosave_note_edit(st->active_slot); send_fx_state_reply(); break;
    case 7u: st->split.pan_a    = v; autosave_note_edit(st->active_slot); send_fx_state_reply(); break;
    case 8u: st->split.pan_b    = v; autosave_note_edit(st->active_slot); send_fx_state_reply(); break;
    case 9u: /* EQ Low Cut */
        dsp_set_eq_cut(-1, v, st->eq_cut.hi_cc);
        autosave_note_edit(st->active_slot);
        send_fx_state_reply();
        break;
    case 10u: /* EQ High Cut */
        dsp_set_eq_cut(-1, st->eq_cut.lo_cc, v);
        autosave_note_edit(st->active_slot);
        send_fx_state_reply();
        break;
    case 11u: case 12u: case 13u: case 14u: case 15u: case 16u:
    case 17u: case 18u: case 19u: case 20u: case 21u: case 22u: {
        int unit = (pidx >= 17u) ? 1 : 0;
        uint8_t field = (uint8_t)(unit ? (pidx - 17u) : (pidx - 11u));
        cab_mic_cfg_t cfg = st->cab_mic[unit];
        switch (field) {
        case 0u: cfg.mic1_pos  = v; break;
        case 1u: cfg.mic1_dist = v; break;
        case 2u: cfg.mic2_pos  = v; break;
        case 3u: cfg.mic2_dist = v; break;
        case 4u: cfg.mic_blend = v; break;
        default: cfg.room_mix  = v; break;
        }
        dsp_set_cab_mic(unit, &cfg);
        autosave_note_edit(st->active_slot);
        send_fx_state_reply();
        break;
    }
    default:
        if (pidx >= 23u && pidx < 33u) {
            uint8_t bi = (uint8_t)(pidx - 23u);
            eq_ext_cfg_t cfg = st->eq_ext;
            cfg.bands[bi].gain_cc = v;
            dsp_set_eq_ext(-1, &cfg);
            autosave_note_edit(st->active_slot);
            send_fx_state_reply();
        }
        break;
    }
}

static void knob_turned(dsp_state_t *st, uint8_t knob, float pos, int fresh) {
    uint8_t v = f_to_cc(pos);
    /* Mode 4 Pedalboard Mode (#12): Bass/Mid/Treble/Main directly tweak focused slot's p[0..3]
     * (ALT layer Main stays Master Volume so stage volume is always one tap away). */
    if (st->stomp_mode == 4u) {
        if (knob == 3u && st->alt_layer) {
            apply_ext_knob(st, 0u, v, pos);
            return;
        }
        uint8_t blk = (st->pb_focus < FX_NUM_BLOCKS) ? st->pb_focus : FX_DRIVE;
        if (knob < 4u) {
            autosave_note_edit(st->active_slot);
            dsp_set_fx_param(blk, knob, v);
            send_fx_state_reply();
            return;
        }
    }
    knob_target_t t = knob_map_get(&st->knobs, st->alt_layer ? 1u : 0u, knob);
    if (t.block == KNOB_BLK_EXT && t.pidx < KNOB_EXT_COUNT) {
        apply_ext_knob(st, t.pidx, v, pos);
        return;
    }
    if (t.block < FX_NUM_BLOCKS && t.pidx < 4u) {
        autosave_note_edit(st->active_slot);
        if (fx_param_is_mix(t.block, t.pidx)) dsp_set_fx_enable(t.block, (v > 2u) ? 1u : 0u);
        dsp_set_fx_param(t.block, t.pidx, v);
        send_fx_state_reply();
        return;
    }
    if (knob == 3u) {
        if (!st->alt_layer) {
            st->volume = pos;
            if (!st->vol_follow_knob) autosave_note_edit(st->active_slot); /* else not per preset */
            send_param_report(PARAM_VOLUME, f_to_cc(st->volume));
            /* Software amplitude scalar on test-tone TX samples (pure loudness, cannot alter pitch) */
            codec_set_tx_volume(pos);
        } else {
            st->gain = pos;
            autosave_note_edit(st->active_slot);
            dsp_sync_legacy_knobs_to_fx();
            send_param_report(PARAM_GAIN, f_to_cc(st->gain));
        }
        return;
    }
    autosave_note_edit(st->active_slot);
    if (!st->alt_layer && dsp_eq_knob(knob, pos, fresh)) {
        /* Main layer on a multi-band EQ (v1.3.7): the knob drives the EQ's band gains */
        send_fx_state_reply();
        return;
    }
    if (!st->alt_layer) {
        /* Main layer: tone stack Bass / Mid / Treble (legacy CC 15 / 16 / 17) */
        if (knob == 0u) st->bass = pos;
        else if (knob == 1u) st->mid = pos;
        else st->treble = pos;
        dsp_sync_legacy_knobs_to_fx();
        send_param_report((uint8_t)(PARAM_BASS + knob), v);
        return;
    }
    /* ALT layer, as printed on the pedal (the stock firmware's jobs): Gate threshold / Compressor
     * amount (v1.3.43; was Delay mix) / Reverb mix, switching the block on and off */
    static const uint8_t ALT_BLOCK[KNOB_COUNT] = { FX_GATE, FX_COMP, FX_REVERB };
    static const uint8_t ALT_PIDX[KNOB_COUNT]  = { 0u, 0u, 2u };
    dsp_set_fx_enable(ALT_BLOCK[knob], (v > 2u) ? 1u : 0u);
    dsp_set_fx_param(ALT_BLOCK[knob], ALT_PIDX[knob], v);
    send_fx_state_reply();
}

/* Preset switch asked for on the pedal (footswitch, controller, program change): edits of the outgoing
 * preset that auto-save hasn't written yet stay in its slot. */
static int switch_preset(int slot) {
    if (!cold_code_ready()) return 0;
    autosave_before_switch(dsp_state()->active_slot);
    return dsp_select_slot(slot);
}

COLD_TEXT static void preset_changed_reports(int pedal_slot);

static void select_slot_and_notify(int slot) {
    if (switch_preset(slot)) { /* 1 only with the cold code ready */
        preset_changed_reports(slot);
        pedal_ui_flash_all(15u);
    }
}

/* The USB host selected a preset (SysEx 0x27 SELECT_PRESET): no PRESET report back, it knows. */
COLD_TEXT static void select_slot_for_app(int slot) {
    if (switch_preset(slot)) {
        preset_changed_reports(-1);
        pedal_ui_flash_all(12u);
    }
}

static void select_next_valid_slot(void) {
    dsp_state_t *st = dsp_state();
    uint16_t mask = dsp_valid_slot_mask();
    for (int step = 1; step <= DSP_NUM_SLOTS; step++) {
        int cand = (st->active_slot + step) % DSP_NUM_SLOTS;
        if (mask & (1u << cand)) {
            select_slot_and_notify(cand);
            return;
        }
    }
}

static void select_prev_valid_slot(void) {
    dsp_state_t *st = dsp_state();
    uint16_t mask = dsp_valid_slot_mask();
    for (int step = 1; step <= DSP_NUM_SLOTS; step++) {
        int cand = (st->active_slot + DSP_NUM_SLOTS - step) % DSP_NUM_SLOTS;
        if (mask & (1u << cand)) {
            select_slot_and_notify(cand);
            return;
        }
    }
}

COLD_TEXT static int pack7_bytes(const uint8_t *src, int n, uint8_t *dst) {
    int out = 0, i = 0;
    while (i < n) {
        int grp = n - i;
        if (grp > 7) grp = 7;
        uint8_t msbs = 0;
        for (int k = 0; k < grp; k++) {
            if (src[i + k] & 0x80u) msbs |= (uint8_t)(1u << k);
        }
        dst[out++] = msbs;
        for (int k = 0; k < grp; k++) {
            dst[out++] = src[i + k] & 0x7Fu;
        }
        i += grp;
    }
    return out;
}

static uint32_t unpack_u32_5(const uint8_t *p) {
    return ((uint32_t)(p[0] & 0x7Fu)) |
           ((uint32_t)(p[1] & 0x7Fu) << 7) |
           ((uint32_t)(p[2] & 0x7Fu) << 14) |
           ((uint32_t)(p[3] & 0x7Fu) << 21) |
           ((uint32_t)(p[4] & 0x0Fu) << 28);
}

/* Steady flat-DC indicator LEDs during flash backup / verify / install operations (zero PWM
 * switching so LEDs never inject 3.3 V rail ripple while FlexSPI reads/writes QSPI flash). */
static uint8_t  g_backup_led_mode = 0;        /* 0=off, 1=SHA256 steady blue, 2=steady progress bar, 3=steady green done */
static uint8_t  g_backup_pct = 0;             /* 0..100 */
static uint16_t g_backup_led_ticks = 0;       /* watchdog / done countdown (10ms ticks) */

static void backup_led_render(void) {
    if (g_backup_led_mode == 1u) {
        /* Single steady DC Blue indicator on ALT during double-read SHA-256 (0 Hz switching, minimal draw). */
        board_led_set_dc(LED_BASS, 0, 0, 0);
        board_led_set_dc(LED_MID,  0, 0, 0);
        board_led_set_dc(LED_TREB, 0, 0, 0);
        board_led_set_dc(LED_ALT,  0, 0, 1);
    } else if (g_backup_led_mode == 2u) {
        /* Steady DC 4-LED progress bar: ALT solid Blue, BASS/MID/TREB light solid Green at 25/50/75%. */
        uint8_t p = g_backup_pct;
        board_led_set_dc(LED_BASS, 0, p >= 25u ? 1 : 0, 0);
        board_led_set_dc(LED_MID,  0, p >= 50u ? 1 : 0, 0);
        board_led_set_dc(LED_TREB, 0, p >= 75u ? 1 : 0, 0);
        board_led_set_dc(LED_ALT,  0, 0, 1);
    } else if (g_backup_led_mode == 3u) {
        /* Done / verified: steady solid DC Green across all 4 LEDs (no rainbow, no strobe). */
        for (int l = 0; l < 4; l++) board_led_set_dc(l, 0, 1, 0);
    }
}

static uint8_t  g_sha_prog_pass = 0;
static uint8_t  g_sha_prog_mode = 0;
static uint8_t  g_sha_prog_last_pct = 0;
static uint32_t g_sha_prog_steps = 0;
static uint32_t g_sha_prog_total = 0;

COLD_TEXT static void sha_prog_emit(uint8_t pass, uint8_t mode, uint8_t pct) {
    if (pct > 100u) pct = 100u;
    uint8_t msg[9] = {
        0xF0u, 0x7Du, 0x4Eu, 0x32u, 0x4Au,
        (uint8_t)(pass & 0x7Fu),
        (uint8_t)(mode & 0x7Fu),
        (uint8_t)(pct & 0x7Fu),
        0xF7u
    };
    usb_midi_send_sysex(msg, sizeof(msg));
    usb_midi_flush_tx(2u);
}

COLD_TEXT static void sha_prog_begin(uint8_t pass, uint8_t mode, uint32_t total_steps) {
    g_sha_prog_pass = pass;
    g_sha_prog_mode = mode;
    g_sha_prog_steps = 0u;
    g_sha_prog_total = total_steps;
    g_sha_prog_last_pct = 0u;
    if (total_steps > 0u) sha_prog_emit(pass, mode, 0u);
}

COLD_TEXT static void sha_prog_end(void) {
    g_sha_prog_total = 0u;
}

COLD_TEXT static void qspi_tx_keepalive(void) {
    /* Keep LEDs completely quiet (flat DC set once before the read); only service USB SOF / MIDI TX
     * and emit lightweight 0x67 verify progress ticks (~every 2%) during full-chip SHA-256 passes. */
    if (g_sha_prog_total > 0u) {
        g_sha_prog_steps++;
        uint32_t pct = (g_sha_prog_steps * 100u) / g_sha_prog_total;
        if (pct > 100u) pct = 100u;
        if (pct >= (uint32_t)g_sha_prog_last_pct + 2u || (pct == 100u && g_sha_prog_last_pct < 100u)) {
            g_sha_prog_last_pct = (uint8_t)pct;
            sha_prog_emit(g_sha_prog_pass, g_sha_prog_mode, (uint8_t)pct);
            return;
        }
    }
    usb_midi_flush_tx(2u);
}

static void qspi_save_pins(void) {
    g_qspi_mux10 = IOMUXC_SW_MUX_CTL_PAD_GPIO_SD_B1_10;
    g_qspi_pad10 = IOMUXC_SW_PAD_CTL_PAD_GPIO_SD_B1_10;
    g_qspi_mux11 = IOMUXC_SW_MUX_CTL_PAD_GPIO_SD_B1_11;
    g_qspi_pad11 = IOMUXC_SW_PAD_CTL_PAD_GPIO_SD_B1_11;
    g_qspi_pins_saved = 1u;
}

COLD_TEXT static int qspi_ensure_ready(void) {
    if (!qspi_ro_get_info()->ready) {
        if (!qspi_ro_init(NULL)) return 0;
        qspi_save_pins();
    } else if (g_qspi_pins_saved &&
               (IOMUXC_SW_MUX_CTL_PAD_GPIO_SD_B1_10 != g_qspi_mux10 ||
                IOMUXC_SW_PAD_CTL_PAD_GPIO_SD_B1_10 != g_qspi_pad10 ||
                IOMUXC_SW_MUX_CTL_PAD_GPIO_SD_B1_11 != g_qspi_mux11 ||
                IOMUXC_SW_PAD_CTL_PAD_GPIO_SD_B1_11 != g_qspi_pad11)) {
        IOMUXC_SW_MUX_CTL_PAD_GPIO_SD_B1_10 = g_qspi_mux10;
        IOMUXC_SW_PAD_CTL_PAD_GPIO_SD_B1_10 = g_qspi_pad10;
        IOMUXC_SW_MUX_CTL_PAD_GPIO_SD_B1_11 = g_qspi_mux11;
        IOMUXC_SW_PAD_CTL_PAD_GPIO_SD_B1_11 = g_qspi_pad11;
        qspi_ro_reclaim_pins();
    }
    return qspi_ro_get_info()->ready ? 1 : 0;
}

/* ── Installed-firmware check (SysEx 0x4A -> reply 0x6F <status>) ──────────────────────────────
 * Is the OpenRig firmware installed in flash byte-identical to the one running (which may have
 * been loaded into RAM)? Compared 512 bytes per main-loop pass so audio keeps running.
 * status: 0 = identical, 1 = different, 2 = no OpenRig installed, 3 = flash unreadable. */
#define FW_IMAGE_RAM   0x20220040u /* where the firmware binary starts in RAM (link_fw.ld) */
#define FW_IMAGE_FLASH 0x60003000u /* where the installer puts it in flash (boot_meta fw_src) */
static struct {
    uint8_t  active;
    uint8_t  stage; /* 0 = OCRAM FW image, 1 = cold blob (SDRAM part, then its ITCM part) */
    uint32_t pos, len, cold_len;
    uint32_t mux10, pad10, mux11, pad11;
} g_fwcmp;

static uint32_t fw_image_len(void) {
    uint32_t end = (uint32_t)(uintptr_t)&__data_lma + (uint32_t)((uintptr_t)&__data_end - (uintptr_t)&__data_start);
    return (end - FW_IMAGE_RAM + 3u) & ~3u;
}

/* The compare runs from SDRAM (it reads flash through qspi_ro, cold code itself): only the
 * one-line check per main-loop pass stays in the boot image. */
COLD_TEXT static void fw_compare_finish(uint8_t status) {
    g_fwcmp.active = 0u;
    IOMUXC_SW_MUX_CTL_PAD_GPIO_SD_B1_10 = g_fwcmp.mux10; /* codec I2C pins back */
    IOMUXC_SW_PAD_CTL_PAD_GPIO_SD_B1_10 = g_fwcmp.pad10;
    IOMUXC_SW_MUX_CTL_PAD_GPIO_SD_B1_11 = g_fwcmp.mux11;
    IOMUXC_SW_PAD_CTL_PAD_GPIO_SD_B1_11 = g_fwcmp.pad11;
    uint8_t r[7] = { 0xF0, 0x7D, 0x4E, 0x32, 0x6F, status, 0xF7 };
    usb_midi_send_sysex(r, sizeof(r));
}

COLD_TEXT static void fw_compare_start(void) {
    g_fwcmp.mux10 = IOMUXC_SW_MUX_CTL_PAD_GPIO_SD_B1_10;
    g_fwcmp.pad10 = IOMUXC_SW_PAD_CTL_PAD_GPIO_SD_B1_10;
    g_fwcmp.mux11 = IOMUXC_SW_MUX_CTL_PAD_GPIO_SD_B1_11;
    g_fwcmp.pad11 = IOMUXC_SW_PAD_CTL_PAD_GPIO_SD_B1_11;
    if (!qspi_ensure_ready()) { fw_compare_finish(3u); return; }
    if (qspi_is_openrig_installed() != 1) { fw_compare_finish(2u); return; }
    uint32_t meta[4];
    if (!qspi_ro_read(QSPI_OPENRIG_MAGIC_OFF, (uint8_t *)meta, sizeof(meta))) { fw_compare_finish(3u); return; }
    g_fwcmp.len = fw_image_len();
    /* the whole cold blob as installed: its SDRAM part, then its ITCM part when that was loaded */
    g_fwcmp.cold_len = !cold_code_ready() ? 0u
                     : ext_itcm_ready() ? (uint32_t)((uintptr_t)&__ext_itcm_lma - (uintptr_t)&__cold_lma)
                                          + (uint32_t)((uintptr_t)&__ext_itcm_end - (uintptr_t)&__ext_itcm_start)
                                        : (uint32_t)((uintptr_t)&__cold_end - (uintptr_t)&__cold_start);
    if (meta[1] != FW_IMAGE_FLASH || meta[2] != FW_IMAGE_RAM || meta[3] != g_fwcmp.len) { fw_compare_finish(1u); return; }
    g_fwcmp.stage = 0u;
    g_fwcmp.pos = 0u;
    g_fwcmp.active = 1u;
}

COLD_TEXT static void fw_compare_work(void) {
    uint8_t buf[512];
    if (g_fwcmp.stage == 0u) {
        uint32_t n = g_fwcmp.len - g_fwcmp.pos;
        if (n > sizeof(buf)) n = sizeof(buf);
        if (!qspi_ro_read((FW_IMAGE_FLASH - 0x60000000u) + g_fwcmp.pos, buf, n)) { fw_compare_finish(3u); return; }
        if (memcmp(buf, (const void *)(uintptr_t)(FW_IMAGE_RAM + g_fwcmp.pos), n) != 0) { fw_compare_finish(1u); return; }
        g_fwcmp.pos += n;
        if (g_fwcmp.pos >= g_fwcmp.len) {
            if (g_fwcmp.cold_len > 0u) {
                g_fwcmp.stage = 1u;
                g_fwcmp.pos = 0u;
            } else {
                fw_compare_finish(0u);
            }
        }
    } else {
        uint32_t n = g_fwcmp.cold_len - g_fwcmp.pos;
        if (n > sizeof(buf)) n = sizeof(buf);
        /* the SDRAM part sits at SDRAM_BASE; the ITCM part (after it in flash) at __ext_itcm_start */
        const uint32_t xoff = (uint32_t)((uintptr_t)&__ext_itcm_lma - (uintptr_t)&__cold_lma);
        const uint32_t head = (uint32_t)((uintptr_t)&__cold_end - (uintptr_t)&__cold_start);
        uintptr_t live;
        if (g_fwcmp.pos >= xoff) {
            live = (uintptr_t)&__ext_itcm_start + (g_fwcmp.pos - xoff);
        } else {
            live = SDRAM_BASE + g_fwcmp.pos;
            if (g_fwcmp.pos + n > head) n = head - g_fwcmp.pos; /* stop at the end of the SDRAM part */
            if (n == 0u) { g_fwcmp.pos = xoff; return; }   /* alignment gap: on to the ITCM part */
        }
        if (!qspi_ro_read(COLD_FLASH_OFFSET + g_fwcmp.pos, buf, n)) { fw_compare_finish(3u); return; }
        if (memcmp(buf, (const void *)live, n) != 0) { fw_compare_finish(1u); return; }
        g_fwcmp.pos += n;
        if (g_fwcmp.pos >= g_fwcmp.cold_len) fw_compare_finish(0u);
    }
}

static inline void fw_compare_step(void) {
    if (g_fwcmp.active) fw_compare_work();
}

/* ── Persistent 16-Slot Onboard Storage (QSPI 0x100000 header + 0x110000 pool) ── */
#define PERSIST_HDR_MAGIC   0x4C47524Fu /* "ORGL" */
#define PERSIST_HDR_VERSION 1u

typedef struct {
    uint32_t         magic;              /* 0x4C47524F ("ORGL") */
    uint32_t         version;            /* 1 */
    uint32_t         pool_size;          /* QSPI_PERSIST_POOL_LEN (0x34000) */
    uint32_t         pool_crc32;         /* CRC32 of 0x20248000..0x2027BFFF */
    uint8_t          active_slot;
    uint8_t          stomp_mode;
    uint8_t          ab_slot_a;
    uint8_t          ab_slot_b;
    uint8_t          ext_count;
    uint8_t          ext_led_mode;
    uint8_t          ext_bank_colors[4];
    uint8_t          ext_slots[16];
    uint8_t          vol_follow_knob;
    uint8_t          hp_boost_cc;
    uint8_t          input_trim_cc;
    uint8_t          trails_en;
    uint8_t          tuner_hold_en;
    uint8_t          tuner_mute;
    uint8_t          midi_map_count;
    uint8_t          autosave_en;        /* v1.3.6: 1 = auto-save edits made on the pedal (was reserved: 0) */
    uint8_t          autosave_saved[2];  /* v1.3.6: presets auto-saved since OpenRig took them in (lo, hi) */
    midi_map_entry_t midi_map[MIDI_MAP_MAX];
    uint32_t         hdr_crc32;          /* CRC32 over all bytes before hdr_crc32 */
} openrig_persist_hdr_t;

/* v1.3.0: LED feedback of the mappings, right after the header in the header sector. The header
 * format is unchanged, so older firmware still reads it (and a header save by older firmware
 * erases this block: the mappings then simply have no LED feedback). */
#define PERSIST_EXT_MAGIC 0x31584D4Fu /* "OMX1" */
typedef struct {
    uint32_t  magic;
    uint8_t   count;                     /* mappings covered (= midi_map_count when saved) */
    uint8_t   reserved[3];
    midi_fb_t fb[MIDI_MAP_MAX];
    uint32_t  crc32;                     /* CRC32 over all bytes before crc32 */
} openrig_persist_ext_t;

/* v1.3.51: the Global output modes, after the LED block. Older firmware erases it on a header save
 * (the Global values then start at Stereo amp with computer playback on, as before). */
#define PERSIST_OUT_MAGIC 0x3154554Fu /* "OUT1" */
typedef struct {
    uint32_t magic;
    uint8_t  usb_g;
    uint8_t  hp_g;
    uint8_t  hp_mix_off;                 /* 0 = computer playback on the headphones (default) */
    uint8_t  usb_audio;                  /* v1.3.53: USB_AUDIO_UAC2 (0, the default: older firmware
                                          * wrote 0 here) or USB_AUDIO_UAC1 */
    uint32_t crc32;                      /* CRC32 over all bytes before crc32 */
} openrig_persist_out_t;

/* v1.3.52: the pedal's tempo, after the output modes. Older firmware erases it on a header save
 * (the tempo then starts at 120 BPM). */
#define PERSIST_TMP_MAGIC 0x31504D54u /* "TMP1" */
typedef struct {
    uint32_t magic;
    uint16_t bpm_x10;
    uint8_t  reserved[2];
    uint32_t crc32;                      /* CRC32 over all bytes before crc32 */
} openrig_persist_tmp_t;

/* v1.3.60 (#46): global Output Limiter settings, after tempo in the header sector. */
#define PERSIST_LIM_MAGIC 0x314D494Cu /* "LIM1" */
typedef struct {
    uint32_t magic;
    uint8_t  enabled;                    /* 0 = off (default), 1 = on */
    uint8_t  ceil_cc;                    /* 0..127 -> -12.7..0.0 dBFS (default 117 = -1.0 dB) */
    uint8_t  reserved[2];
    uint32_t crc32;                      /* CRC32 over all bytes before crc32 */
} openrig_persist_lim_t;

typedef struct {
    openrig_persist_hdr_t hdr;
    openrig_persist_ext_t ext;
    openrig_persist_out_t out;
    openrig_persist_tmp_t tmp;
    openrig_persist_lim_t lim;
} openrig_persist_sector_t;

COLD_TEXT static void persist_lim_fill(openrig_persist_lim_t *l) {
    const dsp_state_t *st = dsp_state();
    memset(l, 0, sizeof(*l));
    l->magic   = PERSIST_LIM_MAGIC;
    l->enabled = st->out_lim_en ? 1u : 0u;
    l->ceil_cc = st->out_lim_ceil_cc & 0x7Fu;
    l->crc32   = qspi_crc32((const uint8_t *)l, (uint32_t)offsetof(openrig_persist_lim_t, crc32));
}

COLD_TEXT static int persist_lim_valid(const openrig_persist_lim_t *l) {
    return l->magic == PERSIST_LIM_MAGIC &&
           l->crc32 == qspi_crc32((const uint8_t *)l, (uint32_t)offsetof(openrig_persist_lim_t, crc32));
}

COLD_TEXT static int persist_lim_same(const openrig_persist_lim_t *l) {
    openrig_persist_lim_t now;
    persist_lim_fill(&now);
    return persist_lim_valid(l) && memcmp(l, &now, sizeof(now)) == 0;
}

COLD_TEXT static void persist_lim_load(const openrig_persist_lim_t *l) {
    if (persist_lim_valid(l)) dsp_set_out_limiter(l->enabled, l->ceil_cc);
}

COLD_TEXT static void persist_tmp_fill(openrig_persist_tmp_t *t) {
    memset(t, 0, sizeof(*t));
    t->magic = PERSIST_TMP_MAGIC;
    t->bpm_x10 = dsp_state()->bpm_x10;
    t->crc32 = qspi_crc32((const uint8_t *)t, (uint32_t)offsetof(openrig_persist_tmp_t, crc32));
}

COLD_TEXT static int persist_tmp_valid(const openrig_persist_tmp_t *t) {
    return t->magic == PERSIST_TMP_MAGIC &&
           t->crc32 == qspi_crc32((const uint8_t *)t, (uint32_t)offsetof(openrig_persist_tmp_t, crc32));
}

COLD_TEXT static int persist_tmp_same(const openrig_persist_tmp_t *t) {
    return persist_tmp_valid(t) && t->bpm_x10 == dsp_state()->bpm_x10;
}

COLD_TEXT static void persist_tmp_load(const openrig_persist_tmp_t *t) {
    if (persist_tmp_valid(t)) dsp_set_bpm(t->bpm_x10); /* else dsp_init's 120 BPM */
}

COLD_TEXT static void persist_out_fill(openrig_persist_out_t *o) {
    const dsp_state_t *st = dsp_state();
    memset(o, 0, sizeof(*o));
    o->magic = PERSIST_OUT_MAGIC;
    o->usb_g = st->out_usb_g;
    o->hp_g = st->out_hp_g;
    o->hp_mix_off = st->hp_mix_usb ? 0u : 1u;
    o->usb_audio = usb_dev_audio_mode();
    o->crc32 = qspi_crc32((const uint8_t *)o, (uint32_t)offsetof(openrig_persist_out_t, crc32));
}

COLD_TEXT static int persist_out_valid(const openrig_persist_out_t *o) {
    return o->magic == PERSIST_OUT_MAGIC &&
           o->crc32 == qspi_crc32((const uint8_t *)o, (uint32_t)offsetof(openrig_persist_out_t, crc32));
}

COLD_TEXT static int persist_out_same(const openrig_persist_out_t *o) {
    openrig_persist_out_t now;
    persist_out_fill(&now);
    return persist_out_valid(o) && memcmp(o, &now, sizeof(now)) == 0;
}

COLD_TEXT static void persist_out_load(const openrig_persist_out_t *o) {
    dsp_state_t *st = dsp_state();
    if (!persist_out_valid(o)) return; /* dsp_init defaults */
    st->out_usb_g = out_clamp(OUT_USB, o->usb_g);
    st->out_hp_g = out_clamp(OUT_HP, o->hp_g);
    st->hp_mix_usb = o->hp_mix_off ? 0u : 1u;
    usb_dev_set_audio_mode(o->usb_audio); /* before usb_role_init: it picks the device to be */
}

COLD_TEXT static void persist_ext_fill(openrig_persist_ext_t *x, uint8_t mc) {
    dsp_state_t *st = dsp_state();
    memset(x, 0, sizeof(*x));
    x->magic = PERSIST_EXT_MAGIC;
    x->count = mc;
    x->reserved[0] = st->stomp_hold_action & 1u;
    x->reserved[1] = (uint8_t)(st->stomp_lock_mask & 0xFFu);
    x->reserved[2] = (uint8_t)((st->stomp_lock_mask >> 8) & 0xFFu);
    memcpy(x->fb, g_midi_fb, (size_t)mc * sizeof(midi_fb_t));
    x->crc32 = qspi_crc32((const uint8_t *)x, (uint32_t)offsetof(openrig_persist_ext_t, crc32));
}

static int persist_ext_valid(const openrig_persist_ext_t *x, uint8_t mc) {
    return x->magic == PERSIST_EXT_MAGIC && x->count == mc &&
           x->crc32 == qspi_crc32((const uint8_t *)x, (uint32_t)offsetof(openrig_persist_ext_t, crc32));
}

#define COLD_FLASH_FLAG_ADDR  0x2027FFE0u
#define COLD_FLASH_FLAG_MAGIC 0x464C5348u /* "FLSH" stamped by boot_stub.c on cold QSPI boot */

/* Auto-save settings read from the header at boot (handed to autosave_init). */
static uint8_t  g_boot_autosave_en;
static uint16_t g_boot_autosave_saved;

COLD_TEXT static void persist_restore_presets(int from_flash);

__attribute__((optimize("Os")))
static void persist_load_from_flash(void) {
    /* On cold QSPI boot ("FLSH" stamped by boot_stub), FlexSPI1 AHB @ 0x6000_0000 is already live
     * from NXP Boot ROM -> fast direct AHB memcpy (~5 ms).
     * On RAM-only SDP boot (Step 1 firmware update or RAM test), probe QSPI read-only via
     * qspi_ensure_ready() + qspi_ro_read(): if OpenRig is already installed with a CRC-valid preset
     * bank at 0x100000/0x110000, load the user's real 16 saved presets into RAM immediately so
     * updating or RAM-testing NEVER drops back to Factory Default Slot 0. Zero flash writes happen
     * here, and g_booted_from_flash stays 0 on RAM boot. */
    volatile uint32_t *flag = (volatile uint32_t *)COLD_FLASH_FLAG_ADDR;
    int from_flash = (*flag == COLD_FLASH_FLAG_MAGIC);
    if (from_flash) {
        *flag = 0u;
        g_booted_from_flash = 1u;
    }
    /* Preset restore runs from SDRAM (as do the flash helpers it calls). */
    if (cold_code_ready()) persist_restore_presets(from_flash);
}

/* Persistence code runs a few times per session and only from SDRAM (COLD_TEXT), leaving the
 * on-chip code space to what runs every audio block. */
COLD_TEXT static void persist_restore_presets(int from_flash) {
    openrig_persist_hdr_t hdr;
    openrig_persist_ext_t ext;
    openrig_persist_out_t outm;
    openrig_persist_tmp_t tmpm;
    openrig_persist_lim_t limm;
    uint8_t *pool = (uint8_t *)0x20248000u;
    memset(&outm, 0, sizeof(outm));
    memset(&tmpm, 0, sizeof(tmpm));
    memset(&limm, 0, sizeof(limm));

    if (from_flash) {
        const volatile uint32_t *orbg = (const volatile uint32_t *)(0x60000000u + QSPI_OPENRIG_MAGIC_OFF);
        if (*orbg != QSPI_OPENRIG_MAGIC) return;

        memcpy(&hdr, (const void *)(0x60000000u + QSPI_PERSIST_HDR_OFF), sizeof(hdr));
        if (hdr.magic != PERSIST_HDR_MAGIC ||
            hdr.version != PERSIST_HDR_VERSION ||
            hdr.pool_size != QSPI_PERSIST_POOL_LEN) {
            return;
        }
        uint32_t calc_hdr_crc = qspi_crc32((const uint8_t *)&hdr,
                                           (uint32_t)offsetof(openrig_persist_hdr_t, hdr_crc32));
        if (calc_hdr_crc != hdr.hdr_crc32) return;

        memcpy(pool, (const void *)(0x60000000u + QSPI_PERSIST_POOL_OFF), QSPI_PERSIST_POOL_LEN);
        if (qspi_crc32(pool, QSPI_PERSIST_POOL_LEN) != hdr.pool_crc32) {
            /* Pool corrupted: restore clean Factory A2-Lite defaults! */
            dsp_init();
            return;
        }
        memcpy(&ext, (const void *)(0x60000000u + QSPI_PERSIST_HDR_OFF + offsetof(openrig_persist_sector_t, ext)), sizeof(ext));
        memcpy(&outm, (const void *)(0x60000000u + QSPI_PERSIST_HDR_OFF + offsetof(openrig_persist_sector_t, out)), sizeof(outm));
        memcpy(&tmpm, (const void *)(0x60000000u + QSPI_PERSIST_HDR_OFF + offsetof(openrig_persist_sector_t, tmp)), sizeof(tmpm));
        memcpy(&limm, (const void *)(0x60000000u + QSPI_PERSIST_HDR_OFF + offsetof(openrig_persist_sector_t, lim)), sizeof(limm));
    } else {
        if (!qspi_ensure_ready() || qspi_is_openrig_installed() != 1) return;
        if (!qspi_ro_read(QSPI_PERSIST_HDR_OFF, (uint8_t *)&hdr, (uint32_t)sizeof(hdr))) return;
        if (hdr.magic != PERSIST_HDR_MAGIC ||
            hdr.version != PERSIST_HDR_VERSION ||
            hdr.pool_size != QSPI_PERSIST_POOL_LEN) {
            return;
        }
        uint32_t calc_hdr_crc = qspi_crc32((const uint8_t *)&hdr,
                                           (uint32_t)offsetof(openrig_persist_hdr_t, hdr_crc32));
        if (calc_hdr_crc != hdr.hdr_crc32) return;

        for (uint32_t off = 0u; off < QSPI_PERSIST_POOL_LEN; off += 4096u) {
            if (!qspi_ro_read(QSPI_PERSIST_POOL_OFF + off, pool + off, 4096u)) {
                dsp_init();
                return;
            }
        }
        if (qspi_crc32(pool, QSPI_PERSIST_POOL_LEN) != hdr.pool_crc32) {
            dsp_init();
            return;
        }
        if (!qspi_ro_read(QSPI_PERSIST_HDR_OFF + (uint32_t)offsetof(openrig_persist_sector_t, ext),
                          (uint8_t *)&ext, (uint32_t)sizeof(ext))) {
            memset(&ext, 0, sizeof(ext));
        }
        (void)qspi_ro_read(QSPI_PERSIST_HDR_OFF + (uint32_t)offsetof(openrig_persist_sector_t, out),
                           (uint8_t *)&outm, (uint32_t)sizeof(outm));
        (void)qspi_ro_read(QSPI_PERSIST_HDR_OFF + (uint32_t)offsetof(openrig_persist_sector_t, tmp),
                           (uint8_t *)&tmpm, (uint32_t)sizeof(tmpm));
        (void)qspi_ro_read(QSPI_PERSIST_HDR_OFF + (uint32_t)offsetof(openrig_persist_sector_t, lim),
                           (uint8_t *)&limm, (uint32_t)sizeof(limm));
    }

    dsp_state_t *st = dsp_state();
    st->stomp_mode      = (hdr.stomp_mode <= 4u) ? hdr.stomp_mode : 0u;
    st->ab_slot_a       = hdr.ab_slot_a & 0x0Fu;
    st->ab_slot_b       = hdr.ab_slot_b & 0x0Fu;
    st->vol_follow_knob = hdr.vol_follow_knob ? 1u : 0u;
    st->hp_boost_cc     = hdr.hp_boost_cc & 0x7Fu;
    st->input_trim_cc   = hdr.input_trim_cc & 0x7Fu;
    st->trails_en       = hdr.trails_en ? 1u : 0u;
    persist_out_load(&outm);
    persist_tmp_load(&tmpm);
    persist_lim_load(&limm);
    st->tuner_hold_en   = hdr.tuner_hold_en ? 1u : 0u;
    st->tuner_mute      = hdr.tuner_mute ? 1u : 0u;
    g_boot_autosave_en    = (hdr.autosave_en == 1u) ? 1u : 0u;
    g_boot_autosave_saved = (uint16_t)(hdr.autosave_saved[0] | ((uint16_t)hdr.autosave_saved[1] << 8));

    uint8_t mc = hdr.midi_map_count;
    if (mc > MIDI_MAP_MAX) mc = (uint8_t)MIDI_MAP_MAX;
    g_midi_map_count = mc;
    if (mc > 0u) {
        memcpy(g_midi_map, hdr.midi_map, (size_t)mc * sizeof(midi_map_entry_t));
    }
    memset(g_midi_fb, 0, sizeof(g_midi_fb));
    if (persist_ext_valid(&ext, mc)) {
        memcpy(g_midi_fb, ext.fb, (size_t)mc * sizeof(midi_fb_t));
        st->stomp_hold_action = ext.reserved[0] & 1u;
        st->stomp_lock_mask   = (uint16_t)(ext.reserved[1] | ((uint16_t)ext.reserved[2] << 8));
    }

    pt_load_flash(from_flash); /* per-type memory (v1.3.55), before a slot goes live */
    uint8_t target = hdr.active_slot & 0x0Fu;
    if (!dsp_select_slot((int)target)) {
        uint16_t mask = dsp_valid_slot_mask();
        int picked = 0;
        for (int s = 0; s < DSP_NUM_SLOTS; s++) {
            if (mask & (1u << s)) {
                dsp_select_slot(s);
                picked = 1;
                break;
            }
        }
        if (!picked) {
            dsp_init();
            return;
        }
    }
    dsp_set_ext_stomp_cfg(hdr.ext_count, hdr.ext_led_mode, hdr.ext_bank_colors, hdr.ext_slots);
}

/* Slots whose RAM holds edits the user hasn't saved (marked by the app, SysEx 0x3E: it writes a
 * preset's unsaved edits into its slot before switching to it). A flash save keeps the saved
 * (flash) records for them, so saving one preset never saves another preset's unsaved edits. */
static uint16_t g_draft_mask = 0u;

/* Was a CRC-valid pool saved to flash before (so it holds a saved copy of every slot)? */
COLD_TEXT static int persist_flash_pool_valid(void) {
    openrig_persist_hdr_t h;
    if (!qspi_ro_read(QSPI_PERSIST_HDR_OFF, (uint8_t *)&h, (uint32_t)sizeof(h))) return 0;
    if (h.magic != PERSIST_HDR_MAGIC ||
        h.version != PERSIST_HDR_VERSION ||
        h.pool_size != QSPI_PERSIST_POOL_LEN) {
        return 0;
    }
    return qspi_crc32((const uint8_t *)&h,
                      (uint32_t)offsetof(openrig_persist_hdr_t, hdr_crc32)) == h.hdr_crc32;
}

/* SD_B1_10/11 mux/pad, shared by the QSPI and the AK4619VN bit-banged I2C: saved before a flash
 * write and put back after it, so the codec keeps working. */
typedef struct { uint32_t mux10, pad10, mux11, pad11; } codec_pins_t;

static codec_pins_t codec_pins_save(void) {
    codec_pins_t c = { IOMUXC_SW_MUX_CTL_PAD_GPIO_SD_B1_10, IOMUXC_SW_PAD_CTL_PAD_GPIO_SD_B1_10,
                       IOMUXC_SW_MUX_CTL_PAD_GPIO_SD_B1_11, IOMUXC_SW_PAD_CTL_PAD_GPIO_SD_B1_11 };
    return c;
}

static void codec_pins_restore(codec_pins_t c) {
    IOMUXC_SW_MUX_CTL_PAD_GPIO_SD_B1_10 = c.mux10;
    IOMUXC_SW_PAD_CTL_PAD_GPIO_SD_B1_10 = c.pad10;
    IOMUXC_SW_MUX_CTL_PAD_GPIO_SD_B1_11 = c.mux11;
    IOMUXC_SW_PAD_CTL_PAD_GPIO_SD_B1_11 = c.pad11;
}

static void persist_hdr_autosave_fill(openrig_persist_hdr_t *h) {
    uint16_t m = autosave_saved_mask();
    h->autosave_en       = autosave_enabled() ? 1u : 0u;
    h->autosave_saved[0] = (uint8_t)(m & 0xFFu);
    h->autosave_saved[1] = (uint8_t)(m >> 8);
}

static int persist_hdr_autosave_same(const openrig_persist_hdr_t *h) {
    openrig_persist_hdr_t want = *h;
    persist_hdr_autosave_fill(&want);
    return want.autosave_en == h->autosave_en && want.autosave_saved[0] == h->autosave_saved[0] &&
           want.autosave_saved[1] == h->autosave_saved[1];
}

/* Pumps one 48-frame (1 ms) audio block without re-entering USB MIDI polling. */
COLD_TEXT static int flash_hold_pump_once(void) {
    board_led_pwm_tick();
    if (codec_rx_available() >= DSP_BLOCK_SIZE) {
        float hw_l[DSP_BLOCK_SIZE], hw_r[DSP_BLOCK_SIZE];
        float dac_l[DSP_BLOCK_SIZE], dac_r[DSP_BLOCK_SIZE];
        codec_read_48(hw_l, hw_r);
        dsp_process_hw_block(hw_l, hw_r, dac_l, dac_r);
        codec_write_48(dac_l, dac_r);
        return 1;
    }
    return 0;
}

/* Fades BOTH 1/4" DAC and USB Audio IN smoothly to digital silence (8 ms) and freezes UAC2 on
 * constant-rate 48 kHz silence before a flash write, so macOS CoreAudio / Windows UAC2 never
 * sees clicks, clock-servo swings, or dropped microframes on Save (fw v1.3.56, #35). */
COLD_TEXT static int flash_audio_hold_enter(void) {
    int was_held = dsp_output_hold_active();
    dsp_set_output_hold(1);
    uint32_t t0 = board_cycles();
    while (!dsp_output_silent() && (uint32_t)(board_cycles() - t0) < (18u * 600000u)) {
        (void)flash_hold_pump_once();
    }
    int extra = 0;
    t0 = board_cycles();
    while (extra < 2 && (uint32_t)(board_cycles() - t0) < (6u * 600000u)) {
        if (flash_hold_pump_once()) extra++;
    }
    if (usb_dev_uac2_available()) usb_uac2_set_hold(1);
    return was_held;
}

COLD_TEXT static void flash_audio_hold_leave(int was_held) {
    dsp_usb_rings_clear_for_resume();
    int pre = 0;
    uint32_t t0 = board_cycles();
    while (pre < 3 && (uint32_t)(board_cycles() - t0) < (8u * 600000u)) {
        if (flash_hold_pump_once()) pre++;
    }
    if (usb_dev_uac2_available()) usb_uac2_set_hold(0);
    if (!was_held) dsp_set_output_hold(0);
}

COLD_TEXT static int persist_save_to_flash(void) {
    int was_held = flash_audio_hold_enter();
    codec_pins_t pins = codec_pins_save();
    int ok = 0;
    if (qspi_ensure_ready() && qspi_is_openrig_installed() == 1) {
        /* CRITICAL SAFETY RULE: only reaches here when "ORBG" magic is confirmed in QSPI flash! */
        const uint8_t *pool = (const uint8_t *)0x20248000u;
        /* Sector 0 (all per-slot records): slots with unsaved edits keep their flash copies. */
        const uint8_t *sector0 = pool;
        if (g_draft_mask != 0u && persist_flash_pool_valid()) {
            memcpy(g_fw_sec_buf, pool, 4096u);
            sector0 = g_fw_sec_buf;
            for (int k = 0; k < DSP_NUM_SLOTS; k++) {
                if ((g_draft_mask >> k) & 1u) {
                    if (!dsp_restore_saved_slot_records(g_fw_sec_buf, QSPI_PERSIST_POOL_OFF, k)) {
                        sector0 = pool; /* can't read the saved copy: save as before */
                        break;
                    }
                }
            }
        }
        uint32_t pool_crc = qspi_crc32_update(0xFFFFFFFFu, sector0, 4096u);
        pool_crc = ~qspi_crc32_update(pool_crc, pool + 4096u, QSPI_PERSIST_POOL_LEN - 4096u);
        ok = 1;
        for (uint32_t off = 0u; off < QSPI_PERSIST_POOL_LEN; off += 4096u) {
            if (qspi_write_sector_verified(QSPI_PERSIST_POOL_OFF + off, (off == 0u) ? sector0 : pool + off, 4096u) == 0) {
                ok = 0;
                break;
            }
            if (g_backup_led_mode != 0u) {
                backup_led_render();
            } else {
                board_led_pwm_tick();
            }
            usb_midi_flush_tx(2u);
        }

        if (ok) {
            const dsp_state_t *st = dsp_state();
            openrig_persist_sector_t sec;
            memset(&sec, 0, sizeof(sec));
            sec.hdr.magic           = PERSIST_HDR_MAGIC;
            sec.hdr.version         = PERSIST_HDR_VERSION;
            sec.hdr.pool_size       = QSPI_PERSIST_POOL_LEN;
            sec.hdr.pool_crc32      = pool_crc;
            sec.hdr.active_slot     = st->active_slot;
            sec.hdr.stomp_mode      = st->stomp_mode;
            sec.hdr.ab_slot_a       = st->ab_slot_a;
            sec.hdr.ab_slot_b       = st->ab_slot_b;
            sec.hdr.ext_count       = st->ext_count;
            sec.hdr.ext_led_mode    = st->ext_led_mode;
            memcpy(sec.hdr.ext_bank_colors, st->ext_bank_colors, 4u);
            memcpy(sec.hdr.ext_slots, st->ext_slots, 16u);
            sec.hdr.vol_follow_knob = st->vol_follow_knob;
            sec.hdr.hp_boost_cc     = st->hp_boost_cc;
            sec.hdr.input_trim_cc   = st->input_trim_cc;
            sec.hdr.trails_en       = st->trails_en;
            sec.hdr.tuner_hold_en   = st->tuner_hold_en;
            sec.hdr.tuner_mute      = st->tuner_mute;
            persist_hdr_autosave_fill(&sec.hdr);
            uint8_t mc = (g_midi_map_count <= MIDI_MAP_MAX) ? g_midi_map_count : (uint8_t)MIDI_MAP_MAX;
            sec.hdr.midi_map_count  = mc;
            if (mc > 0u) {
                memcpy(sec.hdr.midi_map, g_midi_map, (size_t)mc * sizeof(midi_map_entry_t));
            }
            sec.hdr.hdr_crc32 = qspi_crc32((const uint8_t *)&sec.hdr,
                                       (uint32_t)offsetof(openrig_persist_hdr_t, hdr_crc32));
            persist_ext_fill(&sec.ext, mc);
            persist_out_fill(&sec.out);
            persist_tmp_fill(&sec.tmp);
            persist_lim_fill(&sec.lim);
            if (qspi_write_sector_verified(QSPI_PERSIST_HDR_OFF, (const uint8_t *)&sec,
                                           (uint32_t)sizeof(sec)) == 0) {
                ok = 0;
            }
        }
        /* Per-type memory (v1.3.55) in its own sector; the presets don't depend on it. */
        if (ok) (void)pt_save_flash(g_draft_mask);
    }

    codec_pins_restore(pins);
    flash_audio_hold_leave(was_held);
    return ok;
}

/* Saves the MIDI mapping table, its LED feedback and the footswitch mode to flash (rewrites the
 * header sector, presets untouched), so learned mappings and a mode changed on the pedal (ALT +
 * stomp) survive a power cycle without a preset save. Only for
 * firmware started from flash with a saved header (never a RAM test over an install). Writes
 * only when something changed.
 * Returns 0 saved, 1 unchanged, 2 not possible here (RAM boot / nothing saved yet), 3 write failed. */
COLD_TEXT static uint8_t persist_save_header_settings(void) {
    if (!g_booted_from_flash) return 2u;
    codec_pins_t pins = codec_pins_save();
    uint8_t res = 2u;
    openrig_persist_sector_t sec;
    openrig_persist_hdr_t *hdr = &sec.hdr;
    if (qspi_ensure_ready() && qspi_is_openrig_installed() == 1 &&
        qspi_ro_read(QSPI_PERSIST_HDR_OFF, (uint8_t *)&sec, (uint32_t)sizeof(sec)) &&
        hdr->magic == PERSIST_HDR_MAGIC && hdr->version == PERSIST_HDR_VERSION &&
        hdr->pool_size == QSPI_PERSIST_POOL_LEN &&
        hdr->hdr_crc32 == qspi_crc32((const uint8_t *)hdr, (uint32_t)offsetof(openrig_persist_hdr_t, hdr_crc32))) {
        uint8_t mc = (g_midi_map_count <= MIDI_MAP_MAX) ? g_midi_map_count : (uint8_t)MIDI_MAP_MAX;
        if (hdr->stomp_mode == dsp_state()->stomp_mode && persist_hdr_autosave_same(hdr) &&
            hdr->midi_map_count == mc && memcmp(hdr->midi_map, g_midi_map, (size_t)mc * sizeof(midi_map_entry_t)) == 0 &&
            persist_ext_valid(&sec.ext, mc) &&
            sec.ext.reserved[0] == (dsp_state()->stomp_hold_action & 1u) &&
            sec.ext.reserved[1] == (uint8_t)(dsp_state()->stomp_lock_mask & 0xFFu) &&
            sec.ext.reserved[2] == (uint8_t)((dsp_state()->stomp_lock_mask >> 8) & 0xFFu) &&
            memcmp(sec.ext.fb, g_midi_fb, (size_t)mc * sizeof(midi_fb_t)) == 0 && persist_out_same(&sec.out) &&
            persist_tmp_same(&sec.tmp) && persist_lim_same(&sec.lim)) {
            res = 1u;
        } else {
            int was_held = flash_audio_hold_enter();
            hdr->stomp_mode = dsp_state()->stomp_mode;
            persist_hdr_autosave_fill(hdr);
            hdr->midi_map_count = mc;
            memset(hdr->midi_map, 0, sizeof(hdr->midi_map));
            memcpy(hdr->midi_map, g_midi_map, (size_t)mc * sizeof(midi_map_entry_t));
            hdr->hdr_crc32 = qspi_crc32((const uint8_t *)hdr, (uint32_t)offsetof(openrig_persist_hdr_t, hdr_crc32));
            persist_ext_fill(&sec.ext, mc);
            persist_out_fill(&sec.out);
            persist_tmp_fill(&sec.tmp);
            persist_lim_fill(&sec.lim);
            res = qspi_write_sector_verified(QSPI_PERSIST_HDR_OFF, (const uint8_t *)&sec, (uint32_t)sizeof(sec)) ? 0u : 3u;
            codec_pins_restore(pins);
            flash_audio_hold_leave(was_held);
            return res;
        }
    }
    codec_pins_restore(pins);
    return res;
}

/* ---- Tempo (v1.3.52, tempo.h) ----
 * Taps come from a mapped MIDI button (a controller on the pedal, or the computer) or OpenRig's Tap
 * button (SysEx 0x4F). The pedal counts them itself, so tap tempo works without the app. */
static tempo_tap_t g_tap;
static uint32_t g_ms_now, g_ms_cyc;     /* free-running ms clock from the cycle counter */
static uint32_t g_bpm_save_tick;
static uint8_t  g_bpm_save_due;

/* ms since power-up. Called at least every 10 ms (tempo_tick), well inside the counter's 7 s wrap. */
COLD_TEXT static uint32_t tempo_clock_ms(void) {
    uint32_t d = (uint32_t)(board_cycles() - g_ms_cyc) / 600000u; /* 600 MHz */
    g_ms_now += d;
    g_ms_cyc += d * 600000u;
    return g_ms_now;
}

/* The BPM changed: synced blocks follow, the editor hears it, and it goes to flash once it has
 * been left alone for 2 s (a run of taps would otherwise write flash on every tap). */
COLD_TEXT static void tempo_bpm_changed(void) {
    (void)dsp_tempo_apply();
    send_fx_state_reply();
    g_bpm_save_tick = g_ui_tick + 200u;
    g_bpm_save_due = 1u;
}

COLD_TEXT static void tempo_tap_now(void) {
    pedal_ui_flash_all(10u); /* every tap flashes the pedal (100 ms), so you know it landed */
    uint16_t bpm = tempo_tap(&g_tap, tempo_clock_ms());
    if (bpm == 0u) return;
    /* a Delay on Free takes the tapped beat as its Time: an edit, like turning its knob */
    int free_moved = dsp_tempo_tap_free(bpm);
    if (free_moved) controller_edit();
    if (bpm == dsp_state()->bpm_x10) {
        if (free_moved) send_fx_state_reply();
        return;
    }
    dsp_set_bpm(bpm);
    tempo_bpm_changed();
}

/* Live spectrum for OpenRig's EQ graph (spectrum.h, v1.3.54). SysEx 0x53 <block> starts it, or
 * keeps it going, for 3 s; 0x53 0x7F stops it. While it runs, the editor gets
 * F0 7D 4E 32 7A <block> <64 input bands> <64 output bands> F7 about 25 times a second, sent only
 * when the USB MIDI line is idle. Anyone else, or no request for 3 s, turns it off. */
static uint32_t g_spec_until;

COLD_TEXT static void spectrum_request(uint8_t blk) {
    if (blk >= FX_NUM_BLOCKS) {
        g_spec_block = SPEC_OFF;
        return;
    }
    if (g_spec_block != blk) {
        g_spec_block = SPEC_OFF; /* the audio thread stops writing before the rings restart */
        spectrum_reset();
        g_spec_block = blk;
    }
    g_spec_until = g_ui_tick + 300u;
}

COLD_TEXT static void spectrum_tick(uint32_t now) {
    if (g_spec_block == SPEC_OFF) return;
    if ((int32_t)(now - g_spec_until) >= 0 || g_proto.role != PROTO_ROLE_EDITOR) {
        g_spec_block = SPEC_OFF;
        return;
    }
    if ((now & 3u) != 2u || !usb_midi_tx_idle() || !ext_itcm_ready()) return;
    uint8_t msg[6u + 2u * SPEC_BANDS + 1u];
    msg[0] = 0xF0u; msg[1] = 0x7Du; msg[2] = 0x4Eu; msg[3] = 0x32u; msg[4] = 0x7Au;
    msg[5] = g_spec_block;
    if (!spectrum_analyse(&msg[6], &msg[6u + SPEC_BANDS])) return;
    msg[sizeof msg - 1u] = 0xF7u;
    usb_midi_send_sysex(msg, (int)sizeof msg);
}

/* 100 Hz. Re-derives the synced blocks every tick, so a model change or the SDRAM delays coming up
 * are followed too (it only writes, and only reports, what changed). */
COLD_TEXT static void tempo_tick(void) {
    (void)tempo_clock_ms();
    if (dsp_tempo_apply()) send_fx_state_reply();
    if (g_bpm_save_due && (int32_t)(g_ui_tick - g_bpm_save_tick) >= 0) {
        g_bpm_save_due = 0u;
        (void)persist_save_header_settings(); /* only firmware started from flash writes */
    }
}

COLD_TEXT static void send_flash_chunk_reply(uint32_t offset, uint32_t len) {
    /* Max 512B raw -> 604B SysEx (fits safely inside Windows midir's 1024B WinMM SysEx buffer
     * AND blasts in ONE single g_mid_tx[2048] USB Bulk DMA transfer!) */
    if (len == 0u || len > 512u) len = 512u;
    uint8_t raw[10 + 512];
    uint8_t ok = (uint8_t)qspi_ro_read(offset, raw + 10, len);
    uint32_t crc = ok ? qspi_crc32(raw + 10, len) : 0u;
    raw[0] = (uint8_t)(offset & 0xFFu);
    raw[1] = (uint8_t)((offset >> 8) & 0xFFu);
    raw[2] = (uint8_t)((offset >> 16) & 0xFFu);
    raw[3] = (uint8_t)((offset >> 24) & 0xFFu);
    raw[4] = (uint8_t)(len & 0xFFu);
    raw[5] = (uint8_t)((len >> 8) & 0xFFu);
    raw[6] = (uint8_t)(crc & 0xFFu);
    raw[7] = (uint8_t)((crc >> 8) & 0xFFu);
    raw[8] = (uint8_t)((crc >> 16) & 0xFFu);
    raw[9] = (uint8_t)((crc >> 24) & 0xFFu);

    uint8_t syx[640];
    int o = 0;
    syx[o++] = 0xF0u; syx[o++] = 0x7Du; syx[o++] = 0x4Eu; syx[o++] = 0x32u;
    syx[o++] = 0x6Au; /* FLASH_CHUNK reply */
    syx[o++] = ok ? 0u : 1u;
    o += pack7_bytes(raw, ok ? (int)(10u + len) : 10, syx + o);
    syx[o++] = 0xF7u;
    usb_midi_flush_tx(200u);
    usb_midi_send_sysex(syx, o);
    usb_midi_flush_tx(200u);
}

/* ── Public SysEx Controller Protocol v1 (controller_proto.h, docs/sysex-protocol.md) ──────────
 * main.c reads the pedal's state for it and sends; the session, gate and message bytes live in
 * controller_proto.c. All of it runs from SDRAM. */

typedef char gate_knob_map_check[(KNOB_MAP_WIRE == 12u) ? 1 : -1]; /* GATE_KNOB_MAP_WIRE */
typedef char proto_blocks_check[(PROTO_BLOCKS == FX_NUM_BLOCKS && PROTO_SLOTS == DSP_NUM_SLOTS) ? 1 : -1];
typedef char proto_params_check[(PROTO_PARAM_FIRST == PARAM_FIRST &&
                                 PROTO_PARAM_FIRST + PROTO_PARAM_COUNT - 1u == PARAM_LAST) ? 1 : -1];

/* A firmware install, flash backup or install check is running (ERROR 4 for what would disturb it). */
COLD_TEXT static int proto_busy(void) {
    return g_fw_unlocked || g_fwcmp.active || g_backup_led_mode == 1u || g_backup_led_mode == 2u;
}

COLD_TEXT static void proto_send_error(uint8_t cmd, uint8_t code) {
    uint8_t msg[PROTO_ERROR_LEN];
    usb_midi_send_sysex(msg, proto_error_msg(msg, cmd, code));
}

COLD_TEXT static void proto_send_hello_reply(uint8_t wire_role) {
    proto_hello_info_t h;
    h.role        = wire_role;
    h.fw_major    = FW_VERSION_MAJOR;
    h.fw_minor    = FW_VERSION_MINOR;
    h.fw_patch    = FW_VERSION_PATCH;
    h.active_slot = dsp_state()->active_slot;
    h.features    = (uint16_t)(PROTO_FEAT_TUNER | PROTO_FEAT_METERS | PROTO_FEAT_NAMES | PROTO_FEAT_BLOCKS |
                               (looper_ready() ? PROTO_FEAT_LOOPER : 0u));
    h.installed   = g_booted_from_flash;
    uint8_t msg[PROTO_HELLO_REPLY_LEN];
    usb_midi_send_sysex(msg, proto_hello_reply_msg(msg, &h));
}

/* PARAMS 0x77: parameters 14..36 as SET_PARAM takes them (each reads back as the same setting). */
COLD_TEXT static void proto_send_params(void) {
    const dsp_state_t *st = dsp_state();
    uint8_t v[PROTO_PARAM_COUNT];
#define PV(param) v[(param) - PARAM_FIRST]
#define ONOFF(x) ((x) ? 127u : 0u)
    PV(PARAM_GAIN)             = f_to_cc(st->gain);
    PV(PARAM_BASS)             = f_to_cc(st->bass);
    PV(PARAM_MID)              = f_to_cc(st->mid);
    PV(PARAM_TREBLE)           = f_to_cc(st->treble);
    PV(PARAM_VOLUME)           = f_to_cc(st->volume);
    PV(PARAM_BYPASS)           = ONOFF(st->bypass);
    PV(PARAM_ROUTE)            = st->test_riff ? 127u : param_route_value(out_route_legacy_view(st->route_mode, st->out_hp_g));
    PV(PARAM_COLOR)            = st->color_idx & 7u;
    PV(PARAM_USB_REAMP)        = ONOFF(st->usb_reamp);
    PV(PARAM_VOL_FOLLOWS_KNOB) = ONOFF(st->vol_follow_knob);
    PV(PARAM_HP_BOOST)         = st->hp_boost_cc & 0x7Fu;
    PV(PARAM_INPUT_TRIM)       = st->input_trim_cc & 0x7Fu;
    PV(PARAM_STOMP_MODE)       = param_stomp_mode_value(st->stomp_mode);
    PV(PARAM_AB_SLOT_A)        = st->ab_slot_a & 0x0Fu;
    PV(PARAM_AB_SLOT_B)        = st->ab_slot_b & 0x0Fu;
    PV(PARAM_TRAILS)           = ONOFF(st->trails_en);
    PV(PARAM_TUNER)            = ONOFF(tuner_state()->active);
    PV(PARAM_TUNER_HOLD)       = ONOFF(st->tuner_hold_en);
    PV(PARAM_TUNER_MUTE)       = ONOFF(st->tuner_mute);
    PV(PARAM_FREEZE)           = ONOFF(freeze_trigger_held());
    PV(PARAM_STOMP_HOLD)       = ONOFF(st->stomp_hold_action);
    PV(PARAM_PB_FOCUS)         = st->pb_focus & 0x7Fu;
    PV(PARAM_KILL_DRY)         = ONOFF(st->fx_tone.flags & FX_TONE_FLAG_KILL_DRY);
    PV(PARAM_OUT_USB)          = out_route_effective(st->route_mode, OUT_USB, st->out_usb_g);
    PV(PARAM_OUT_HP)           = out_route_effective(st->route_mode, OUT_HP, st->out_hp_g);
    PV(PARAM_OUT_USB_OWN)      = ONOFF(out_route_is_own(st->route_mode, OUT_USB));
    PV(PARAM_OUT_HP_OWN)       = ONOFF(out_route_is_own(st->route_mode, OUT_HP));
    PV(PARAM_HP_MIX)           = ONOFF(st->hp_mix_usb);
    PV(PARAM_OUT_LIM_EN)       = ONOFF(st->out_lim_en);
    PV(PARAM_OUT_LIM_CEIL)     = st->out_lim_ceil_cc & 0x7Fu;
#undef PV
#undef ONOFF
    uint8_t msg[PROTO_PARAMS_LEN];
    usb_midi_send_sysex(msg, proto_params_msg(msg, v));
}

/* The live preset's 14 block records, by block id. */
COLD_TEXT static void proto_read_blocks(uint8_t recs[PROTO_BLOCKS][PROTO_BLOCK_REC_LEN]) {
    const dsp_state_t *st = dsp_state();
    for (uint8_t id = 0; id < PROTO_BLOCKS; id++) {
        int ready = 1;
        if (id == FX_NAM1) ready = st->nam1_ready;
        else if (id == FX_NAM2) ready = st->nam2_ready;
        else if (id == FX_CAB1) ready = st->cab1_ir_ready;
        else if (id == FX_CAB2) ready = st->cab2_ir_ready;
        proto_block_record(recs[id], id, &st->fx[id], ready, st->cab1_ir_long);
    }
}

/* BLOCKS 0x70: the whole chain; from then on the host knows every block. */
COLD_TEXT static void proto_send_blocks(void) {
    uint8_t recs[PROTO_BLOCKS][PROTO_BLOCK_REC_LEN];
    proto_read_blocks(recs);
    (void)proto_shadow_update(&g_proto, recs);
    uint8_t msg[PROTO_BLOCKS_LEN];
    usb_midi_send_sysex(msg, proto_blocks_msg(msg, dsp_state()->active_slot, recs, dsp_state()->chain_order));
}

/* BLOCK 0x71 for each block that changed since the host last heard (`send` 0: only take the
 * current records as heard, for changes the host made itself). */
COLD_TEXT static void proto_report_blocks(int send) {
    uint8_t recs[PROTO_BLOCKS][PROTO_BLOCK_REC_LEN];
    proto_read_blocks(recs);
    uint16_t changed = proto_shadow_update(&g_proto, recs);
    for (uint8_t id = 0; send && changed != 0u && id < PROTO_BLOCKS; id++) {
        if (!((changed >> id) & 1u)) continue;
        uint8_t msg[PROTO_BLOCK_LEN];
        usb_midi_send_sysex(msg, proto_block_msg(msg, recs[id]));
    }
}

/* PRESETS 0x66: the 16 slots with their display names. */
COLD_TEXT static void proto_send_presets(void) {
    const dsp_state_t *st = dsp_state();
    uint16_t mask = dsp_valid_slot_mask();
    proto_preset_t ps[PROTO_SLOTS];
    for (int k = 0; k < (int)PROTO_SLOTS; k++) {
        int filled = (mask >> k) & 1u;
        ps[k].flags = filled ? PROTO_PRESET_FILLED : 0u;
        ps[k].name  = filled ? dsp_slot_name(k) : NULL;
    }
    uint8_t a = st->active_slot & 0x0Fu;
    if ((ps[a].flags & PROTO_PRESET_FILLED) && (((g_draft_mask >> a) & 1u) || dsp_live_differs_from_slot(a))) {
        ps[a].flags |= PROTO_PRESET_EDITED;
    }
    uint8_t msg[PROTO_PRESETS_MAX];
    usb_midi_send_sysex(msg, proto_presets_msg(msg, a, ps));
}

/* After any preset change: PRESET <slot> when it happened on the pedal, then what the new preset
 * brings. The editor keeps getting its private 0x41 + 0x73 (byte for byte as before v1.3.46);
 * any other host gets the public PARAMS + BLOCKS. */
COLD_TEXT static void preset_changed_reports(int pedal_slot) {
    if (pedal_slot >= 0) send_slot_report((uint8_t)pedal_slot);
    if (g_proto.role == PROTO_ROLE_EDITOR) {
        send_ping_reply();
        send_fx_state_reply();
    } else {
        proto_send_params();
        proto_send_blocks();
    }
}

/* Looper state from the pedal's Looper mode (pedal_ui, 5 per second): the editor's stream. A
 * subscribed controller gets the same from proto_tick, in every footswitch mode. */
COLD_TEXT static void looper_report_editor(void) {
    if (g_proto.role == PROTO_ROLE_EDITOR) looper_send_state();
}

/* A looper change made through a mapping: to whoever follows the looper. */
COLD_TEXT static void looper_report_change(void) {
    if (proto_stream_on(&g_proto, PROTO_STREAM_LOOPER)) looper_send_state();
}

/* 100 Hz while a host other than the editor is connected (fw_main): block reports for changes made
 * on the pedal (at once when marked, and a 4 Hz sweep for what settles later, such as a capture
 * finishing loading), and the streams it subscribed to, which end after 5 s without a message. */
COLD_TEXT static void proto_tick(uint32_t now) {
    uint8_t streams = proto_streams_live(&g_proto, now);
    if (g_proto.blocks_dirty || (now % 25u) == 0u) proto_report_blocks(1);
    if (streams == 0u || !usb_midi_tx_idle()) return;
    if ((now & 3u) == 0u) {
        if ((streams & PROTO_STREAM_TUNER) && tuner_state()->active) send_tuner_sysex();
        else if (streams & PROTO_STREAM_METERS) send_meters_sysex();
    } else if ((streams & PROTO_STREAM_LOOPER) && (now % 20u) == 2u && looper_ready()) {
        looper_send_state();
    }
}

/* The commands the protocol adds. Returns 0 for any other command (handle_sysex_cmd runs it). */
COLD_TEXT static int handle_proto_cmd(uint8_t cmd, const uint8_t *p, int plen) {
    switch (cmd) {
    case PROTO_CMD_HELLO: {
        int role = proto_on_hello(&g_proto, p, plen, g_ui_tick, proto_busy());
        if (role < 0) {
            proto_send_error(cmd, PROTO_ERR_BUSY);
        } else {
            if (role == PROTO_WIRE_EDITOR) autosave_host_ping(); /* like PING: the app owns saving */
            proto_send_hello_reply((uint8_t)role);
        }
        return 1;
    }
    case PROTO_CMD_SUBSCRIBE:
        proto_on_subscribe(&g_proto, p[0], g_ui_tick);
        return 1;
    case PROTO_CMD_PARAMS_GET:
        proto_send_params();
        return 1;
    case PROTO_CMD_PRESETS_GET:
        proto_send_presets();
        return 1;
    case PROTO_CMD_BLOCKS_GET:
        proto_send_blocks();
        return 1;
    case PROTO_CMD_PRESET_SET_NAME: { /* editor: <slot> <name_len 0..19> <name>, stored in flash */
        uint8_t slot;
        char name[PROTO_NAME_MAX + 1u];
        if (proto_parse_set_name(p, plen, &slot, name) != 0) {
            proto_send_error(cmd, PROTO_ERR_SHORT);
            return 1;
        }
        uint8_t status;
        if (slot >= DSP_NUM_SLOTS || !dsp_set_slot_name((int)slot, name)) status = PROTO_NAME_SLOT_EMPTY;
        else if (!g_booted_from_flash) status = PROTO_NAME_NOT_INSTALLED; /* RAM test: until power off */
        else status = persist_save_to_flash() ? PROTO_NAME_STORED : PROTO_NAME_FLASH_FAILED;
        uint8_t ack[PROTO_NAME_ACK_LEN];
        usb_midi_send_sysex(ack, proto_name_ack_msg(ack, slot, status));
        proto_send_presets();
        return 1;
    }
    default:
        return 0;
    }
}

static void autosave_apply_and_chase(int enabled);

/* ---- USB audio mode (v1.3.53, usb_dev.h) ----
 * 0x58 <saved mode> <link USB_LINK_*> <1 = UAC2 possible (cold blob loaded)> <18 x u32 as 5 x 7 bits,
 * least significant first: usb_uac2_stats_t, zero unless a UAC2 stream ran>. */
static volatile uint8_t g_usb_reattach;    /* 1 = due, 2 = detached since g_usb_reattach_tick */
static uint32_t g_usb_reattach_tick;

COLD_TEXT static void send_usb_audio_report(void) {
    uint8_t out[5 + 3 + USB_UAC2_STATS_WORDS * 5 + 1];
    int k = 0;
    out[k++] = 0xF0; out[k++] = 0x7D; out[k++] = 0x4E; out[k++] = 0x32; out[k++] = 0x58; /* 0x71 is BLOCK (controller_proto.h) */
    out[k++] = usb_dev_audio_mode();
    out[k++] = (uint8_t)(usb_dev_stats()->link & 0x7Fu);
    out[k++] = (cold_code_ready() && ext_itcm_ready()) ? 1u : 0u;
    usb_uac2_stats_t st = {0};
    if (usb_dev_uac2_available()) st = *usb_uac2_stats();
    dsp_usb_out_events(&st.out_dry, &st.out_drop); /* both modes: the ring is the DSP's */
    const uint32_t *w = (const uint32_t *)&st;
    for (int i = 0; i < (int)USB_UAC2_STATS_WORDS; i++) {
        uint32_t v = w[i];
        for (int n = 0; n < 5; n++) out[k++] = (uint8_t)((v >> (7 * n)) & 0x7Fu);
    }
    out[k++] = 0xF7;
    usb_midi_send_sysex(out, k);
}

/* After a mode change: let the reply leave, drop D+ for 400 ms (the host sees an unplug), then come
 * back as the other device. Only while the port is a device: in host mode the next device start
 * picks the new mode anyway. Called from the 100 Hz tick. */
/* After a USB audio switch (0x51): 1 = start the countdown, 2 = still on the bus for 1.5 s, so the
 * host app can close its MIDI ports while the pedal is there (a port that vanishes mid-close
 * wedges WinMM in that process), 3 = off the bus for 400 ms, then back as the other device. */
COLD_TEXT static void usb_reattach_tick(uint32_t tick) {
    if (g_usb_reattach == 1u) {
        if (usb_role_is_host()) { g_usb_reattach = 0u; return; }
        g_usb_reattach_tick = tick;
        g_usb_reattach = 2u;
    } else if (g_usb_reattach == 2u && (uint32_t)(tick - g_usb_reattach_tick) >= 150u) {
        if (usb_role_is_host()) { g_usb_reattach = 0u; return; }
        usb_midi_flush_tx(50u);
        usb_dev_stop();
        g_usb_reattach_tick = tick;
        g_usb_reattach = 3u;
    } else if (g_usb_reattach == 3u && (uint32_t)(tick - g_usb_reattach_tick) >= 40u) {
        g_usb_reattach = 0u;
        if (!usb_role_is_host()) usb_dev_restart();
    }
}

COLD_TEXT static void handle_flush_persist(void) {
    uint8_t status;
    if (!qspi_ensure_ready() || qspi_is_openrig_installed() != 1) {
        status = 1u; /* running in RAM-only mode (stock firmware still in flash) */
    } else {
        status = persist_save_to_flash() ? 0u : 2u;
    }
    uint8_t ack[7] = { 0xF0u, 0x7Du, 0x4Eu, 0x32u, 0x4Bu, status, 0xF7u };
    usb_midi_send_sysex(ack, sizeof(ack));
}

COLD_TEXT static void handle_slot_asset_info(uint8_t slot) {
    uint8_t syx[160];
    int o = 0;
    syx[o++] = 0xF0u; syx[o++] = 0x7Du; syx[o++] = 0x4Eu; syx[o++] = 0x32u;
    syx[o++] = 0x1Eu;
    syx[o++] = (uint8_t)(slot & 0x0Fu);
    for (uint8_t kind = 0u; kind < 4u; kind++) {
        uint8_t flags = 0u;
        uint32_t len = 0u;
        float scale = 0.0f;
        char name[24];
        (void)dsp_get_slot_asset_info((int)slot, kind, &flags, &len, &scale, name);
        syx[o++] = (uint8_t)(flags & 0x7Fu);
        syx[o++] = (uint8_t)((len >> 7) & 0x7Fu);
        syx[o++] = (uint8_t)(len & 0x7Fu);
        uint8_t sraw[4];
        memcpy(sraw, &scale, 4u);
        o += pack7_bytes(sraw, 4, syx + o); /* always 5 bytes */
        int nlen = 0;
        while (nlen < 23 && name[nlen]) nlen++;
        syx[o++] = (uint8_t)nlen;
        for (int i = 0; i < nlen; i++) syx[o++] = (uint8_t)(name[i] & 0x7Fu);
    }
    syx[o++] = 0xF7u;
    usb_midi_send_sysex(syx, o);
}

COLD_TEXT static void handle_slot_asset_read(const uint8_t *p) {
    uint8_t slot = p[0] & 0x0Fu;
    uint8_t kind = p[1] & 0x03u;
    uint32_t off = ((uint32_t)(p[2] & 0x7Fu) << 7) | (uint32_t)(p[3] & 0x7Fu);
    uint32_t len = ((uint32_t)(p[4] & 0x7Fu) << 7) | (uint32_t)(p[5] & 0x7Fu);
    if (len > 256u) len = 256u;
    uint8_t raw[260];
    int ok = dsp_read_slot_asset_chunk((int)slot, kind, off, len, raw);
    uint32_t crc = ok ? qspi_crc32(raw, len) : 0u;
    if (ok) {
        raw[len + 0u] = (uint8_t)(crc & 0xFFu);
        raw[len + 1u] = (uint8_t)((crc >> 8) & 0xFFu);
        raw[len + 2u] = (uint8_t)((crc >> 16) & 0xFFu);
        raw[len + 3u] = (uint8_t)((crc >> 24) & 0xFFu);
    }
    uint8_t syx[330];
    int o = 0;
    syx[o++] = 0xF0u; syx[o++] = 0x7Du; syx[o++] = 0x4Eu; syx[o++] = 0x32u;
    syx[o++] = 0x1Fu;
    syx[o++] = ok ? 0u : 1u;
    syx[o++] = slot;
    syx[o++] = kind;
    syx[o++] = (uint8_t)((off >> 7) & 0x7Fu);
    syx[o++] = (uint8_t)(off & 0x7Fu);
    syx[o++] = (uint8_t)((len >> 7) & 0x7Fu);
    syx[o++] = (uint8_t)(len & 0x7Fu);
    if (ok) {
        o += pack7_bytes(raw, (int)(len + 4u), syx + o);
    }
    syx[o++] = 0xF7u;
    usb_midi_send_sysex(syx, o);
}

COLD_TEXT static void handle_sysex_cmd(uint8_t cmd, const uint8_t *p, int plen) {
    if (cmd == 0x01u) { /* PING / INFO: the OpenRig app, an editor session */
        proto_on_ping(&g_proto);
        autosave_host_ping(); /* the OpenRig app is connected: it owns saving */
        send_ping_reply();
    } else if (cmd == 0x09u) {
        /* SDRAM_STATUS (exp branch): reply 0x59
         *   <ok 0|1>
         *   <free_bytes as 5×7-bit LE>
         *   <march_errs as 5×7-bit LE>  optional payload: <off_5B7> <len_5B7>;
         *     default march = 64 KB at 64 KB (the cold window is not marchable).
         *     UINT32_MAX → all-ones 7-bit digits. */
        uint32_t off = SDRAM_SIZE - 0x10000u, len = 0x10000u;
        if (plen >= 10) {
            off = (uint32_t)(p[0] & 0x7Fu) | ((uint32_t)(p[1] & 0x7Fu) << 7) |
                  ((uint32_t)(p[2] & 0x7Fu) << 14) | ((uint32_t)(p[3] & 0x7Fu) << 21) |
                  ((uint32_t)(p[4] & 0x7Fu) << 28);
            len = (uint32_t)(p[5] & 0x7Fu) | ((uint32_t)(p[6] & 0x7Fu) << 7) |
                  ((uint32_t)(p[7] & 0x7Fu) << 14) | ((uint32_t)(p[8] & 0x7Fu) << 21) |
                  ((uint32_t)(p[9] & 0x7Fu) << 28);
        }
        uint32_t free_b = (uint32_t)sdram_bytes_free();
        uint32_t errs = sdram_ok() ? sdram_march(off, len) : 0xFFFFFFFFu;
        uint8_t msg[18];
        int k = 0;
        msg[k++] = 0xF0; msg[k++] = 0x7D; msg[k++] = 0x4E; msg[k++] = 0x32; msg[k++] = 0x59;
        msg[k++] = (uint8_t)(sdram_ok() ? 1u : 0u);
        for (int i = 0; i < 5; i++) msg[k++] = (uint8_t)((free_b >> (7 * i)) & 0x7Fu);
        for (int i = 0; i < 5; i++) msg[k++] = (uint8_t)((errs >> (7 * i)) & 0x7Fu);
        msg[k++] = 0xF7;
        usb_midi_send_sysex(msg, k);
    } else if (cmd == 0x0Au) {
        /* COLD_PING (exp): call the SDRAM stub only. Reply 0x5A
         *   <result 0=not ready, 1=called, 2=symbol outside window>
         *   <pc token as 5×7-bit LE>  PC must fall in 0x80000000..0x80010000.
         * A fault in the stub halts blue (RAM image only; power-cycle restores flash). */
        uint32_t token = 0;
        int ran = cold_exec_ping(&token);
        uint8_t msg[13];
        int k = 0;
        msg[k++] = 0xF0; msg[k++] = 0x7D; msg[k++] = 0x4E; msg[k++] = 0x32; msg[k++] = 0x5A;
        msg[k++] = (uint8_t)(ran & 0x7Fu);
        for (int i = 0; i < 5; i++) msg[k++] = (uint8_t)((token >> (7 * i)) & 0x7Fu);
        msg[k++] = 0xF7;
        usb_midi_send_sysex(msg, k);
    } else if (cmd == 0x0Bu) {
        /* LOOPER: <op> [a] [b], ops in looper.h (1 select .. 13 treble). Reply 0x5C. */
        uint8_t op = (plen >= 1) ? (p[0] & 0x7Fu) : 6u;
        uint8_t a = (plen >= 2) ? (p[1] & 0x7Fu) : 0u;
        uint8_t b = (plen >= 3) ? (p[2] & 0x7Fu) : 0u;
        looper_cmd(op, a, b, g_ui_tick);
        if (op != 6u) looper_send_state();
    } else if (cmd == 0x02u) { /* CODEC_DIAG: pack codec_stats + tx_buf + 21 AK4619 regs (nibble-encoded) */
        const codec_stats_t *cs = codec_stats();
        uint32_t raw_words[11] = {
            cs->i2c_ok, cs->pll_locked, cs->isr_count, cs->rx_frames, cs->tx_frames,
            cs->rx_overruns, cs->tx_underruns, cs->last_rcsr, cs->last_tcsr,
            (uint32_t)cs->last_adc_l_pk, (uint32_t)cs->last_adc_r_pk
        };
        uint8_t out[6 + 11 * 8 + 21 * 2 + 4];
        int k = 0;
        out[k++] = 0xF0; out[k++] = 0x7D; out[k++] = 0x4E; out[k++] = 0x32; out[k++] = 0x43;
        out[k++] = (uint8_t)(codec_tx_buffered() & 0x7Fu);
        for (int w = 0; w < 11; w++) {
            uint32_t v = raw_words[w];
            for (int n = 7; n >= 0; n--) out[k++] = (uint8_t)((v >> (n * 4)) & 0x0Fu);
        }
        for (uint8_t r = 0; r < 21u; r++) {
            uint8_t rv = 0xEEu;
            (void)codec_i2c_read(r, &rv);
            out[k++] = (uint8_t)((rv >> 4) & 0x0Fu);
            out[k++] = (uint8_t)(rv & 0x0Fu);
        }
        out[k++] = 0xF7;
        codec_reset_adc_peaks();
        usb_midi_send_sysex(out, k);
    } else if (cmd == 0x03u && plen >= 1) { /* CODEC_TEST_TONE: <mode 0..8> */
        codec_set_test_tone(p[0] & 0x0Fu);
    } else if (cmd == 0x04u && plen >= 3) { /* AK4619_WRITE: <reg> <val_hi4> <val_lo4> */
        uint8_t reg = p[0] & 0x7Fu;
        uint8_t val = (uint8_t)(((p[1] & 0x0Fu) << 4) | (p[2] & 0x0Fu));
        int ok = codec_i2c_write(reg, val);
        uint8_t ack[8] = { 0xF0, 0x7D, 0x4E, 0x32, 0x44, reg, (uint8_t)(ok ? 0 : 1), 0xF7 };
        usb_midi_send_sysex(ack, sizeof(ack));
    } else if (cmd == 0x10u && plen >= 1) { /* UPLOAD_BEGIN (NAM1): <slot> [name...] */
        g_ul_slot = p[0] & 0x0Fu;
        g_ul_nam_unit = 0u;
        g_ul_bytes_written = 0;
        memset(g_ul_raw, 0, sizeof(g_ul_raw));
        int ni = 0;
        for (int i = 1; i < plen && ni < 23; i++) {
            g_ul_name[ni++] = (char)(p[i] & 0x7Fu);
        }
        g_ul_name[ni] = '\0';
        uint8_t ack[8] = { 0xF0, 0x7D, 0x4E, 0x32, 0x50, g_ul_slot, 0x00, 0xF7 };
        usb_midi_send_sysex(ack, sizeof(ack));
        pedal_ui_flash_led(LED_ALT, 15u);
    } else if (cmd == 0x13u && plen >= 2) { /* UPLOAD_BEGIN_NAM: <slot> <nam_unit 0|1> [name...] */
        g_ul_slot = p[0] & 0x0Fu;
        g_ul_nam_unit = p[1] & 1u;
        g_ul_bytes_written = 0;
        memset(g_ul_raw, 0, sizeof(g_ul_raw));
        int ni = 0;
        for (int i = 2; i < plen && ni < 23; i++) {
            g_ul_name[ni++] = (char)(p[i] & 0x7Fu);
        }
        g_ul_name[ni] = '\0';
        uint8_t ack[8] = { 0xF0, 0x7D, 0x4E, 0x32, 0x50, g_ul_slot, g_ul_nam_unit, 0xF7 };
        usb_midi_send_sysex(ack, sizeof(ack));
        pedal_ui_flash_led(LED_ALT, 15u);
    } else if (cmd == 0x14u && plen >= 1) { /* CLEAR_NAM2: <slot> */
        uint8_t slot = p[0] & 0x0Fu;
        dsp_clear_nam2(slot);
        uint8_t ack[8] = { 0xF0, 0x7D, 0x4E, 0x32, 0x54, slot, 0x00, 0xF7 };
        usb_midi_send_sysex(ack, sizeof(ack));
    } else if (cmd == 0x15u && plen >= 2) { /* UPLOAD_BEGIN_IR: <slot> <cab_unit 0|1 | 2 = long> [name...] */
        g_ul_slot = p[0] & 0x0Fu;
        g_ul_nam_unit = p[1] & 1u; /* reuse unit field for cab_unit 0=CAB1, 1=CAB2 */
        g_ul_bytes_written = 0;
        memset(g_ul_raw, 0, ((p[1] & 2u) ? CAB_LONG_SAMPLES : CAB_IR_SAMPLES) * 2u + 4u);
        int ni = 0;
        for (int i = 2; i < plen && ni < 23; i++) {
            g_ul_name[ni++] = (char)(p[i] & 0x7Fu);
        }
        g_ul_name[ni] = '\0';
        uint8_t ack[8] = { 0xF0, 0x7D, 0x4E, 0x32, 0x55, g_ul_slot, g_ul_nam_unit, 0xF7 };
        usb_midi_send_sysex(ack, sizeof(ack));
        pedal_ui_flash_led(LED_ALT, 15u);
    } else if (cmd == 0x16u && plen >= 2) { /* UPLOAD_COMMIT_IR: <slot | (silent?0x40:0)> <cab_unit 0|1 | 2 = long> */
        uint8_t slot   = p[0] & 0x0Fu;
        uint8_t silent = (p[0] & 0x40u) ? 1u : 0u;
        uint8_t unit   = p[1] & 1u;
        int ok = 0;
        if ((p[1] & 2u) && g_ul_bytes_written >= (CAB_LONG_SAMPLES * 2u + 4u)) {
            /* Long (2048-sample) IR: always CAB 1 (v1.2.11+) */
            float scale = 1.0f / 32768.0f;
            memcpy(&scale, g_ul_raw, 4u);
            ok = dsp_load_ir_long_ex((int)slot, (const int16_t *)(g_ul_raw + 4u), scale, g_ul_name, (int)silent) != 0;
            unit = 0u;
        } else if (!(p[1] & 2u) && g_ul_bytes_written >= (CAB_IR_SAMPLES * 2u + 4u)) {
            float scale = 1.0f / 32768.0f;
            memcpy(&scale, g_ul_raw, 4u);
            const int16_t *pcm = (const int16_t *)(g_ul_raw + 4u);
            ok = dsp_load_ir_unit_ex((int)slot, (int)unit, pcm, scale, g_ul_name, (int)silent) != 0;
        }
        uint8_t ack[9] = { 0xF0, 0x7D, 0x4E, 0x32, 0x56, slot, unit, (uint8_t)(ok ? 0 : 1), 0xF7 };
        usb_midi_send_sysex(ack, sizeof(ack));
        if (!silent) {
            pedal_ui_flash_all(12u);
        }
    } else if (cmd == 0x17u && plen >= 2) { /* CLEAR_IR: <slot> <cab_unit 0|1> */
        uint8_t slot = p[0] & 0x0Fu;
        uint8_t unit = p[1] & 1u;
        dsp_clear_ir_unit((int)slot, (int)unit);
        uint8_t ack[8] = { 0xF0, 0x7D, 0x4E, 0x32, 0x57, slot, unit, 0xF7 };
        usb_midi_send_sysex(ack, sizeof(ack));
    } else if (cmd == 0x11u && plen >= 4) { /* UPLOAD_CHUNK: <slot> <off_hi7> <off_lo7> <7-bit groups...> */
        uint32_t off = ((uint32_t)(p[1] & 0x7Fu) << 7) | (uint32_t)(p[2] & 0x7Fu);
        int i = 3;
        while (i < plen) {
            uint8_t msbs = p[i++];
            for (int k = 0; k < 7 && i < plen; k++) {
                uint8_t b = (uint8_t)((p[i++] & 0x7Fu) | (((msbs >> k) & 1u) << 7));
                if (off < sizeof(g_ul_raw)) {
                    g_ul_raw[off++] = b;
                    if (off > g_ul_bytes_written) g_ul_bytes_written = off;
                }
            }
        }
        pedal_ui_flash_led(LED_MID, 6u);
    } else if (cmd == 0x12u && plen >= 1) {
        /* UPLOAD_COMMIT: <slot | (silent?0x40:0)>
         *   NAM1: [gain bass mid treb vol color [block_level]]  (v1.3.18+: optional level CC)
         *   NAM2: [block_level]                                 (v1.3.18+: optional; older apps send none)
         * Optional Block Level is stored with the capture so Auto-Match survives slot reload (#14). */
        uint8_t slot   = p[0] & 0x0Fu;
        uint8_t silent = (p[0] & 0x40u) ? 1u : 0u;
        int ok = 0;
        if (g_ul_bytes_written >= sizeof(g_ul_raw)) {
            int res = dsp_load_raw_weights_unit_ex(slot, (int)g_ul_nam_unit, (const float *)g_ul_raw,
                                                   DSP_A2LITE_WEIGHTS, g_ul_name, (int)silent);
            ok = (res != 0);
            if (ok) {
                dsp_state_t *st = dsp_state();
                if (!silent) {
                    /* Preserve unsaved live edits (Split/Cab/FX/EQ/Tone) on the active slot without
                     * silently overwriting the stored slot's saved FX/Split settings. */
                    int keep_live = (slot == st->active_slot);
                    dsp_state_t prev_live;
                    if (keep_live) prev_live = *st;
                    dsp_select_slot(slot);
                    if (keep_live) {
                        st->split      = prev_live.split;
                        st->cab_mic[0] = prev_live.cab_mic[0];
                        st->cab_mic[1] = prev_live.cab_mic[1];
                        st->eq_ext     = prev_live.eq_ext;
                        st->eq_cut     = prev_live.eq_cut;
                        st->fx_tone    = prev_live.fx_tone;
                        st->mtap       = prev_live.mtap;
                        st->knobs      = prev_live.knobs;
                        st->route_mode = prev_live.route_mode;
                        st->bypass     = prev_live.bypass;
                        for (int b = 0; b < FX_NUM_BLOCKS; b++) {
                            st->chain_order[b] = prev_live.chain_order[b];
                            st->block_lane[b]  = prev_live.block_lane[b];
                            st->fx[b]          = prev_live.fx[b];
                        }
                        fx_set_eq_ext(&st->eq_ext);
                        fx_set_eq_cut(st->eq_cut.lo_cc, st->eq_cut.hi_cc);
                        fx_set_tone_cfg(&st->fx_tone);
                    }
                    if (g_ul_nam_unit == 0u) {
                        st->fx[FX_NAM1].enabled = 1u;
                        if (!keep_live && plen >= 7) {
                            float saved_live_vol = st->volume;
                            st->gain      = cc_to_f(p[1]);
                            st->bass      = cc_to_f(p[2]);
                            st->mid       = cc_to_f(p[3]);
                            st->treble    = cc_to_f(p[4]);
                            st->volume    = cc_to_f(p[5]);
                            st->color_idx = p[6] & 7u;
                            dsp_sync_legacy_knobs_to_fx();
                            if (st->vol_follow_knob) st->volume = saved_live_vol;
                        }
                        if (plen >= 8) {
                            st->fx[FX_NAM1].p[1] = p[7] & 0x7Fu; /* Block Level after Auto-Match */
                        }
                        if (!keep_live) {
                            dsp_save_params_to_slot(slot);
                        }
                    } else if (g_ul_nam_unit == 1u) {
                        st->fx[FX_NAM2].enabled = 1u;
                        if (plen >= 2) st->fx[FX_NAM2].p[1] = p[1] & 0x7Fu;
                        if (!keep_live) {
                            dsp_save_params_to_slot(slot);
                        }
                    }
                } else if (slot == st->active_slot && res == 1) {
                    /* Weights genuinely changed on active slot during silent sync: defer reload
                     * until cmd 0x35 arrives with the exact FX enable/routing state (zero burst/click!). */
                    g_silent_active_dirty = 1u;
                }
            }
        }
        uint8_t ack[8] = { 0xF0, 0x7D, 0x4E, 0x32, 0x52, slot, (uint8_t)(ok ? 0 : 1), 0xF7 };
        usb_midi_send_sysex(ack, sizeof(ack));
        if (!silent) {
            pedal_ui_flash_all(20u);
        }
    } else if (cmd == SYSEX_SET_PARAM && plen >= 2) { /* SET_PARAM (v1.3.46): <param> <value> */
        apply_param(p[0] & 0x7Fu, p[1] & 0x7Fu);
    } else if (cmd == SYSEX_SELECT_SLOT && plen >= 1) { /* SELECT_PRESET (v1.3.46): <slot 0..15> */
        if (p[0] < DSP_NUM_SLOTS) select_slot_for_app((int)p[0]);
    } else if (cmd == 0x20u && plen >= 1) { /* SAVE_PARAMS: <slot> */
        uint8_t slot = p[0] & 0x0Fu;
        g_draft_mask &= (uint16_t)~(1u << slot); /* saved now */
        dsp_save_params_to_slot(slot);
        (void)persist_save_to_flash();
        uint8_t ack[8] = { 0xF0, 0x7D, 0x4E, 0x32, 0x60, slot, 0x00, 0xF7 };
        usb_midi_send_sysex(ack, sizeof(ack));
    } else if (cmd == 0x21u && plen >= 2) { /* CLONE_SLOT: <src_slot> <dst_slot> */
        uint8_t src = p[0] & 0x0Fu;
        uint8_t dst = p[1] & 0x0Fu;
        int ok = dsp_clone_slot((int)src, (int)dst);
        uint8_t ack[8] = { 0xF0, 0x7D, 0x4E, 0x32, 0x61, dst, (uint8_t)(ok ? 0 : 1), 0xF7 };
        usb_midi_send_sysex(ack, sizeof(ack));
        if (ok) send_ping_reply();
    } else if (cmd == PROTO_CMD_BLOCK_SET_PARAM && plen >= 3) { /* BLOCK_SET_PARAM: <block 0..13> <pidx 0..3> <val 0..127> */
        if (p[0] < FX_NUM_BLOCKS) {
            dsp_set_fx_param(p[0], p[1] & 0x03u, p[2] & 0x7Fu);
            controller_edit();
        }
    } else if (cmd == PROTO_CMD_BLOCK_SET_ENABLE && plen >= 2) { /* BLOCK_SET_ENABLE: <block 0..13> <en 0|1> */
        if (p[0] < FX_NUM_BLOCKS) {
            dsp_set_fx_enable(p[0], p[1] & 1u);
            controller_edit();
        }
    } else if (cmd == 0x4Du && plen >= 1) { /* CLEAR_SLOT (v1.3.49, #26): <slot>; reply 0x5B <slot> <status> */
        /* status: 0 cleared and saved, 1 refused (slot 0 / the only preset), 2 cleared until power-off
         * (RAM test: nothing is written), 3 cleared but the flash write failed. */
        uint8_t slot = p[0] & 0x0Fu;
        if (slot != 0u && slot == dsp_state()->active_slot) select_next_valid_slot();
        uint8_t status = 1u;
        if (dsp_clear_slot((int)slot)) {
            g_draft_mask &= (uint16_t)~(1u << slot);
            autosave_clear_saved((uint16_t)(1u << slot));
            if (!g_booted_from_flash) status = 2u;
            else status = persist_save_to_flash() ? 0u : 3u;
        }
        uint8_t ack[8] = { 0xF0, 0x7D, 0x4E, 0x32, 0x5B, slot, status, 0xF7 };
        usb_midi_send_sysex(ack, sizeof(ack));
        send_ping_reply();
        proto_send_presets();
    } else if (cmd == 0x32u && plen >= FX_NUM_BLOCKS) { /* FX_SET_ORDER: <b0..b8> */
        uint8_t ord[FX_NUM_BLOCKS];
        for (int i = 0; i < FX_NUM_BLOCKS; i++) ord[i] = p[i] & 0x0Fu;
        int ok = dsp_set_chain_order(ord);
        uint8_t ack[8] = { 0xF0, 0x7D, 0x4E, 0x32, 0x72, (uint8_t)(ok ? 0 : 1), 0x00, 0xF7 };
        usb_midi_send_sysex(ack, sizeof(ack));
    } else if (cmd == 0x33u) { /* FX_GET_STATE: reply 0x73 with full 9-block chain + order + NAM1/2 flags */
        send_fx_state_reply();
    } else if (cmd == 0x34u && plen >= EXT_CFG_PAYLOAD_LEN) { /* STOMP_SET_EXT_CFG (ext_cfg.h) */
        ext_cfg_t c = ext_cfg_from_sysex(p);
        dsp_set_ext_stomp_cfg(c.count, c.led_mode, c.cols, c.slots);
        uint8_t ack[7] = { 0xF0, 0x7D, 0x4E, 0x32, 0x74, 0x00, 0xF7 };
        usb_midi_send_sysex(ack, sizeof(ack));
    } else if (cmd == 0x35u && plen >= (8 + FX_NUM_BLOCKS + FX_NUM_BLOCKS * 6)) {
        /* SLOT_SET_STATE (v2.2): silent direct write of 14-block FX chain + 7-bit models + order + optional lanes/split/mics */
        uint8_t slot = p[0] & 0x0Fu;
        uint8_t ord[FX_NUM_BLOCKS];
        fx_block_t fxb[FX_NUM_BLOCKS];
        for (int i = 0; i < FX_NUM_BLOCKS; i++) ord[i] = p[8 + i] & 0x0Fu;
        int base = 8 + FX_NUM_BLOCKS;
        for (int i = 0; i < FX_NUM_BLOCKS; i++) {
            int o = base + i * 6;
            fxb[i].enabled = p[o] & 1u;
            fxb[i].model   = p[o + 1] & 0x7Fu;
            for (int j = 0; j < 4; j++) fxb[i].p[j] = p[o + 2 + j] & 0x7Fu;
        }
        int ext_off = base + FX_NUM_BLOCKS * 6;
        uint8_t lanes_buf[FX_NUM_BLOCKS];
        split_cfg_t sp_buf;
        cab_mic_cfg_t mic_buf[2];
        const uint8_t *lanes_ptr = NULL;
        const split_cfg_t *sp_ptr = NULL;
        const cab_mic_cfg_t *mics_ptr = NULL;
        if (plen >= ext_off + FX_NUM_BLOCKS + 9) {
            for (int i = 0; i < FX_NUM_BLOCKS; i++) lanes_buf[i] = p[ext_off + i] & 3u;
            int so = ext_off + FX_NUM_BLOCKS;
            sp_buf.enabled    = p[so + 0] & 1u;
            sp_buf.split_type = p[so + 1] & 1u;
            sp_buf.xover_cc   = p[so + 2] & 0x7Fu;
            sp_buf.level_a    = p[so + 3] & 0x7Fu;
            sp_buf.level_b    = p[so + 4] & 0x7Fu;
            sp_buf.pan_a      = p[so + 5] & 0x7Fu;
            sp_buf.pan_b      = p[so + 6] & 0x7Fu;
            sp_buf.flags      = p[so + 7] & 0x7Fu;
            sp_buf.blend_cc   = p[so + 8] & 0x7Fu;
            lanes_ptr = lanes_buf;
            sp_ptr    = &sp_buf;
            int mo = so + 9;
            if (plen >= mo + 24) {
                for (int u = 0; u < 2; u++) {
                    int b = mo + u * 12;
                    mic_buf[u].mic1_type  = p[b + 0] & 7u;
                    mic_buf[u].mic1_pos   = p[b + 1] & 0x7Fu;
                    mic_buf[u].mic1_angle = p[b + 2] & 3u;
                    mic_buf[u].mic1_dist  = p[b + 3] & 0x7Fu;
                    mic_buf[u].mic2_type  = p[b + 4] & 0x0Fu;
                    mic_buf[u].mic2_pos   = p[b + 5] & 0x7Fu;
                    mic_buf[u].mic2_angle = p[b + 6] & 3u;
                    mic_buf[u].mic2_dist  = p[b + 7] & 0x7Fu;
                    mic_buf[u].mic_blend  = p[b + 8] & 0x7Fu;
                    mic_buf[u].mic2_phase = p[b + 9] & 1u;
                    mic_buf[u].room_mix   = p[b + 10] & 0x7Fu;
                    mic_buf[u].reserved   = p[b + 11] & 0x7Fu;
                }
                mics_ptr = mic_buf;
            }
        }
        int defer_live = (slot == dsp_state()->active_slot && g_silent_active_dirty) ? 1 : 0;
        int ok = dsp_write_slot_state((int)slot, cc_to_f(p[1]), cc_to_f(p[2]), cc_to_f(p[3]),
                                      cc_to_f(p[4]), cc_to_f(p[5]), p[6] & 7u, route_from_wire7_cold(p[7]),
                                      ord, fxb, lanes_ptr, sp_ptr, mics_ptr, defer_live);
        if (ok && defer_live) {
            g_silent_active_dirty = 0u;
            dsp_select_slot(slot);
        }
        uint8_t ack[8] = { 0xF0, 0x7D, 0x4E, 0x32, 0x75, slot, (uint8_t)(ok ? 0 : 1), 0xF7 };
        usb_midi_send_sysex(ack, sizeof(ack));
    } else if (cmd == 0x36u && plen >= 1) {
        /* MIDI_MAP_SET: onboard 64-entry standalone MIDI mapping table!
         *   subcmd 0: clear all
         *   subcmd 1: add <type 1..3> <ch 0..15|127> <num> <action> <arg0> <arg1> (midi_map_put: several
 *             functions per control since v1.3.46; the same control + function + arg0 updates it)
         *   subcmd 2: query count
         *   subcmd 3: save the table to flash (v1.2.15) -> ack carries a 4th byte, see persist_save_midi_map
         *   subcmd 4: LED feedback (v1.3.0) <type> <ch> <num> <flags> <on> <off> for that mapping
         *             -> ack carries a 4th byte: 1 = mapping found
         *   subcmd 5: read entry (v1.3.0) <index> -> 0x76 5 <index> <count> [<type> <ch> <num> <action>
         *             <arg0> <arg1> <flags> <on> <off>] (no entry bytes when index >= count) */
        uint8_t sub = p[0] & 0x07u;
        if (sub == 3u) {
            uint8_t res = persist_save_header_settings();
            uint8_t ack[9] = { 0xF0, 0x7D, 0x4E, 0x32, 0x76, sub, g_midi_map_count & 0x7Fu, res, 0xF7 };
            usb_midi_send_sysex(ack, sizeof(ack));
            return;
        }
        if (sub == 4u && plen >= 7) {
            uint8_t found = 0u;
            for (uint8_t i = 0; i < g_midi_map_count; i++) {
                if (g_midi_map[i].msg_type == (p[1] & 0x07u) && g_midi_map[i].channel == (p[2] & 0x7Fu) &&
                    g_midi_map[i].number == (p[3] & 0x7Fu)) {
                    g_midi_fb[i].flags = (uint8_t)((g_midi_fb[i].flags & MM_FB_LEARNED) | (p[4] & MM_FB_SEND));
                    g_midi_fb[i].on = p[5] & 0x7Fu;
                    g_midi_fb[i].off = p[6] & 0x7Fu;
                    found = 1u;
                    break;
                }
            }
            controller_feedback_invalidate();
            uint8_t ack[9] = { 0xF0, 0x7D, 0x4E, 0x32, 0x76, sub, g_midi_map_count & 0x7Fu, found, 0xF7 };
            usb_midi_send_sysex(ack, sizeof(ack));
            return;
        }
        if (sub == 5u && plen >= 2) {
            uint8_t i = p[1] & 0x7Fu;
            uint8_t r[18] = { 0xF0, 0x7D, 0x4E, 0x32, 0x76, sub, i, g_midi_map_count & 0x7Fu };
            int n = 8;
            if (i < g_midi_map_count) {
                const midi_map_entry_t *e = &g_midi_map[i];
                r[n++] = e->msg_type; r[n++] = e->channel; r[n++] = e->number;
                r[n++] = e->action; r[n++] = e->arg0; r[n++] = e->arg1;
                r[n++] = g_midi_fb[i].flags & 0x7Fu; r[n++] = g_midi_fb[i].on; r[n++] = g_midi_fb[i].off;
            }
            r[n++] = 0xF7;
            usb_midi_send_sysex(r, n);
            return;
        }
        if (sub == 0u) {
            g_midi_map_count = 0u;
            memset(g_midi_fb, 0, sizeof(g_midi_fb));
            controller_feedback_invalidate();
        } else if (sub == 1u && plen >= 7) {
            midi_map_entry_t e;
            e.msg_type = p[1] & 0x07u;
            e.channel  = p[2] & 0x7Fu;
            e.number   = p[3] & 0x7Fu;
            e.action   = p[4] & 0x7Fu;
            e.arg0     = p[5] & 0x7Fu;
            e.arg1     = p[6] & 0x7Fu;
            uint8_t before = g_midi_map_count;
            int idx = midi_map_put(g_midi_map, &g_midi_map_count, (uint8_t)MIDI_MAP_MAX, &e);
            if (idx >= (int)before) memset(&g_midi_fb[idx], 0, sizeof(midi_fb_t)); /* new: no LED feedback yet */
            controller_feedback_invalidate();
        }
        uint8_t ack[8] = { 0xF0, 0x7D, 0x4E, 0x32, 0x76, sub, g_midi_map_count & 0x7Fu, 0xF7 };
        usb_midi_send_sysex(ack, sizeof(ack));
    } else if (cmd == 0x3Au) {
        /* USB_HOST_INFO (v1.3.0) -> 0x7A <7-bit packed usb_host_info_t>: what the pedal saw on its
         * USB port while it was a host (controllers, hubs, counters, last controller's name). */
        uint8_t r[8 + sizeof(usb_host_info_t) + sizeof(usb_host_info_t) / 7u + 2u];
        int n = 0;
        r[n++] = 0xF0; r[n++] = 0x7D; r[n++] = 0x4E; r[n++] = 0x32; r[n++] = 0x7A;
        n += pack7_bytes((const uint8_t *)usb_host_info(), (int)sizeof(usb_host_info_t), r + n);
        r[n++] = 0xF7;
        usb_midi_send_sysex(r, n);
    } else if (cmd == 0x37u && plen >= 2) { /* FX_SET_MODEL: <block 0..13> <model 0..127> (raw: no type rules) */
        dsp_set_fx_model(p[0] & 0x0Fu, p[1] & 0x7Fu);
    } else if (cmd == 0x18u && plen >= 2) {
        /* SET_BLOCK_TYPE (v1.3.55): <block> <model> [flags PT_SW_*]: the type switch with the pedal's
         * rules and per-type memory. Reply 0x1C <block> <model now> <status PT_*>, then 0x73 and 0x1B. */
        uint8_t blk = p[0] & 0x0Fu, now = 0u;
        int r = pt_switch_type(blk, p[1] & 0x7Fu, (plen >= 3) ? (uint8_t)(p[2] & 0x7Fu) : 0u, &now);
        uint8_t ack[9] = { 0xF0, 0x7D, 0x4E, 0x32, 0x1C, blk, (uint8_t)(now & 0x7Fu), (uint8_t)r, 0xF7 };
        usb_midi_send_sysex(ack, sizeof(ack));
        type_switch_notify(r);
    } else if (cmd == 0x19u && plen >= 1) { /* TYPE_MEM_GET (v1.3.55): <slot|0x7F>; reply 0x1B */
        send_type_mem(p[0] & 0x7Fu);
    } else if (cmd == 0x1Au && plen >= 3) {
        /* TYPE_MEM_PUT (v1.3.55): <slot|0x7F> <part> <more> <records>: part 0 replaces the memory,
         * later parts add to it. Reply 0x1D <slot|0x7F> <part> <0 ok | 1 a record was bad>. */
        uint8_t wire = p[0] & 0x7Fu;
        uint8_t tag = (wire == PT_WIRE_LIVE) ? (uint8_t)PT_SLOT_LIVE : (uint8_t)(wire & 0x0Fu);
        int ok = pt_wire_put(tag, (p[1] & 0x7Fu) == 0u, p + 3, plen - 3);
        uint8_t ack[9] = { 0xF0, 0x7D, 0x4E, 0x32, 0x1D, wire, (uint8_t)(p[1] & 0x7Fu), (uint8_t)(ok ? 0u : 1u), 0xF7 };
        usb_midi_send_sysex(ack, sizeof(ack));
    } else if (cmd == 0x39u && plen >= 13) { /* CAB_SET_MIC_CFG: <unit 0|1> <12 mic bytes> */
        uint8_t unit = p[0] & 1u;
        cab_mic_cfg_t m;
        m.mic1_type  = p[1]  & 7u;
        m.mic1_pos   = p[2]  & 0x7Fu;
        m.mic1_angle = p[3]  & 3u;
        m.mic1_dist  = p[4]  & 0x7Fu;
        m.mic2_type  = p[5]  & 0x0Fu;
        m.mic2_pos   = p[6]  & 0x7Fu;
        m.mic2_angle = p[7]  & 3u;
        m.mic2_dist  = p[8]  & 0x7Fu;
        m.mic_blend  = p[9]  & 0x7Fu;
        m.mic2_phase = p[10] & 1u;
        m.room_mix   = p[11] & 0x7Fu;
        m.reserved   = p[12] & 0x7Fu;
        dsp_set_cab_mic((int)unit, &m);
        uint8_t ack[8] = { 0xF0, 0x7D, 0x4E, 0x32, 0x79, unit, 0x00, 0xF7 };
        usb_midi_send_sysex(ack, sizeof(ack));
    } else if (cmd == 0x38u && plen >= 9) { /* FX_SET_SPLIT: <9 split bytes> [optional 14 lane bytes] */
        split_cfg_t sp;
        sp.enabled    = p[0] & 1u;
        sp.split_type = p[1] & 1u;
        sp.xover_cc   = p[2] & 0x7Fu;
        sp.level_a    = p[3] & 0x7Fu;
        sp.level_b    = p[4] & 0x7Fu;
        sp.pan_a      = p[5] & 0x7Fu;
        sp.pan_b      = p[6] & 0x7Fu;
        sp.flags      = p[7] & 0x7Fu;
        sp.blend_cc   = p[8] & 0x7Fu;
        uint8_t lanes_buf[FX_NUM_BLOCKS];
        const uint8_t *lanes_ptr = NULL;
        if (plen >= 9 + FX_NUM_BLOCKS) {
            for (int i = 0; i < FX_NUM_BLOCKS; i++) lanes_buf[i] = p[9 + i] & 3u;
            lanes_ptr = lanes_buf;
        }
        dsp_set_split_cfg(&sp, lanes_ptr);
        uint8_t ack[7] = { 0xF0, 0x7D, 0x4E, 0x32, 0x78, 0x00, 0xF7 };
        usb_midi_send_sysex(ack, sizeof(ack));
    } else if (cmd == 0x3Bu && plen >= 33) { /* FX_SET_EQ_EXT: <slot 0..15 or 0x7F live> <32 eq bytes> */
        uint8_t target = p[0] & 0x7Fu;
        eq_ext_cfg_t eq;
        for (int i = 0; i < EQ_EXT_MAX_BANDS; i++) {
            eq.bands[i].freq_cc = p[1 + i * 3]     & 0x7Fu;
            eq.bands[i].gain_cc = p[1 + i * 3 + 1] & 0x7Fu;
            eq.bands[i].q_cc    = p[1 + i * 3 + 2] & 0x7Fu;
        }
        eq.level_cc = p[31] & 0x7Fu;
        eq.flags    = (p[32] | EQ_FLAG_VALID) & 0x7Fu;
        int slot_arg = (target < DSP_NUM_SLOTS) ? (int)target : -1;
        dsp_set_eq_ext(slot_arg, &eq);
        if (plen >= 35) dsp_set_eq_cut(slot_arg, p[33], p[34]); /* v1.2.11+: <lo_cut> <hi_cut> */
        uint8_t ack[8] = { 0xF0, 0x7D, 0x4E, 0x32, 0x7B, target, 0x00, 0xF7 };
        usb_midi_send_sysex(ack, sizeof(ack));
    } else if (cmd == 0x3Cu && plen >= 1 + (int)KNOB_MAP_WIRE) { /* KNOB_SET_MAP: <slot 0..15 or 0x7F live> <12 or 16 bytes> */
        uint8_t target = p[0] & 0x7Fu;
        knob_map_t m;
        knob_map_from_wire(&m, &p[1], plen - 1);
        dsp_set_knob_map((target < DSP_NUM_SLOTS) ? (int)target : -1, &m);
        uint8_t ack[8] = { 0xF0, 0x7D, 0x4E, 0x32, 0x7C, target, 0x00, 0xF7 };
        usb_midi_send_sysex(ack, sizeof(ack));
    } else if (cmd == 0x3Du && plen >= 2) { /* STOMP_LOCK_MASK (#7): <lo7> <hi7> -> reply 0x7D */
        uint16_t mask = (uint16_t)((p[0] & 0x7Fu) | ((uint16_t)(p[1] & 0x7Fu) << 7));
        dsp_state()->stomp_lock_mask = mask;
        (void)persist_save_header_settings();
        uint8_t ack[8] = { 0xF0, 0x7D, 0x4E, 0x32, 0x7D, (uint8_t)(mask & 0x7Fu), (uint8_t)((mask >> 7) & 0x7Fu), 0xF7 };
        usb_midi_send_sysex(ack, sizeof(ack));
    } else if (cmd == 0x3Eu && plen >= 2) { /* SLOT_DRAFT: <slot> <1 = holds unsaved edits | 0 = saved> */
        uint8_t slot = p[0] & 0x0Fu;
        if (p[1] & 1u) g_draft_mask |= (uint16_t)(1u << slot);
        else g_draft_mask &= (uint16_t)~(1u << slot);
        uint8_t ack[8] = { 0xF0, 0x7D, 0x4E, 0x32, 0x7E, slot, (uint8_t)(p[1] & 1u), 0xF7 };
        usb_midi_send_sysex(ack, sizeof(ack));
    } else if (cmd == 0x3Fu && plen >= 6) { /* FX_SET_TONE: <slot|0x7F> <dly_lo> <dly_hi> <rev_lo> <rev_hi> <flags> */
        uint8_t target = p[0] & 0x7Fu;
        fx_tone_cfg_t t;
        fx_tone_default(&t);
        t.dly_lo_cc = p[1] & 0x7Fu;
        t.dly_hi_cc = p[2] & 0x7Fu;
        t.rev_lo_cc = p[3] & 0x7Fu;
        t.rev_hi_cc = p[4] & 0x7Fu;
        t.flags     = p[5] & 0x7Fu;
        int slot_arg = (target < DSP_NUM_SLOTS) ? (int)target : -1;
        dsp_set_fx_tone(slot_arg, &t);
        uint8_t ack[8] = { 0xF0, 0x7D, 0x4E, 0x32, 0x7F, target, 0x00, 0xF7 };
        usb_midi_send_sysex(ack, sizeof(ack));
    } else if (cmd == 0x4Bu && plen >= (int)(4u + MTAP_TAPS * 5u)) {
        /* MTAP_SET (v1.3.46): <slot|0x7F> <unit 0/1> <block|0x7F> <flags> 4 x <t_hi t_lo fb pan lvl>; reply 0x64 */
        mtap_sysex_set(p);
    } else if (cmd == 0x4Cu && plen >= 1) { /* MTAP_GET (v1.3.46): <slot|0x7F>; reply 0x64 */
        send_mtap_state(p[0] & 0x7Fu);
    } else if (cmd == 0x4Fu && plen >= 1) {
        /* TEMPO (v1.3.52): 00 <bpm_x10 hi7 lo7> set the BPM | 01 a tap | 02 <slot|0x7F> <block> <div>
         * a block's beat division (tempo.h) | 03 <slot|0x7F> <div[14]> every block's; the editor gets
         * the 0x73 dump with the new tempo */
        uint8_t op = p[0] & 0x7Fu;
        if (op == 0u && plen >= 3) {
            dsp_set_bpm((uint16_t)(((uint16_t)(p[1] & 0x7Fu) << 7) | (p[2] & 0x7Fu)));
            tempo_bpm_changed();
        } else if (op == 1u) {
            tempo_tap_now();
        } else if (op == 2u && plen >= 4) {
            dsp_set_tempo_div((p[1] < DSP_NUM_SLOTS) ? (int)p[1] : -1, p[2] & 0x7Fu, p[3] & 0x7Fu);
            (void)dsp_tempo_apply();
            send_fx_state_reply();
        } else if (op == 3u && plen >= 2 + FX_NUM_BLOCKS) {
            for (uint8_t b = 0; b < FX_NUM_BLOCKS; b++)
                dsp_set_tempo_div((p[1] < DSP_NUM_SLOTS) ? (int)p[1] : -1, b, p[2 + b] & 0x7Fu);
            (void)dsp_tempo_apply();
            send_fx_state_reply();
        }
    } else if (cmd == 0x53u && plen >= 1) { /* SPECTRUM (v1.3.54): <block | 0x7F off>, see spectrum_tick */
        spectrum_request(p[0] & 0x7Fu);
    } else if (cmd == 0x54u) { /* FLUSH_PERSIST (v1.3.60): write RAM preset bank to QSPI flash once */
        handle_flush_persist();
    } else if (cmd == 0x55u && plen >= 1) { /* SLOT_ASSET_INFO (v1.3.60): <slot> -> reply 0x1E */
        handle_slot_asset_info(p[0] & 0x0Fu);
    } else if (cmd == 0x56u && plen >= 6) { /* SLOT_ASSET_READ (v1.3.60): <slot> <kind> <off> <len> -> reply 0x1F */
        handle_slot_asset_read(p);
    } else if (cmd == 0x22u) { /* AUTOSAVE_GET (v1.3.6): reply 0x62 */
        send_autosave_state();
    } else if (cmd == 0x23u && plen >= 1) { /* AUTOSAVE_SET: <0 off | 1 on>, kept in flash + LED chase; reply 0x62 */
        autosave_apply_and_chase((p[0] & 1u) != 0u);
    } else if (cmd == 0x24u && plen >= 3) { /* AUTOSAVE_TAKEN: <mask lo7 mid7 hi2> OpenRig took these in; reply 0x62 */
        uint16_t m = (uint16_t)((p[0] & 0x7Fu) | ((uint16_t)(p[1] & 0x7Fu) << 7) | ((uint16_t)(p[2] & 0x03u) << 14));
        autosave_clear_saved(m);
        (void)persist_save_header_settings();
        send_autosave_state();
    } else if (cmd == 0x25u && plen >= 1) { /* SLOT_GET_STATE: <slot>; reply 0x63 = 0x73 dump of the stored preset + 7 scalars */
        static dsp_state_t view;
        if (dsp_slot_view((int)(p[0] & 0x0Fu), &view)) {
            send_fx_state(&view, 0x63u, 1);
        } else {
            uint8_t nak[7] = { 0xF0, 0x7D, 0x4E, 0x32, 0x63, (uint8_t)(p[0] & 0x0Fu), 0xF7 };
            usb_midi_send_sysex(nak, sizeof(nak));
        }
    } else if (cmd == 0x4Au) { /* FW_INSTALLED_MATCH: reply 0x6F <0 same | 1 different | 2 none | 3 unreadable> */
        if (!g_fwcmp.active) fw_compare_start();
    } else if (cmd == 0x40u) { /* FLASH_RO_INFO: init FlexSPI1 + return JEDEC ID, size & openrig_installed */
        qspi_ro_info_t info;
        memset(&info, 0, sizeof(info));
        int ok = qspi_ro_init(&info);
        if (ok) qspi_save_pins();
        uint8_t raw[16];
        raw[0]  = ok ? 0u : 1u;
        raw[1]  = info.jedec_mfg;
        raw[2]  = info.jedec_type;
        raw[3]  = info.jedec_cap;
        raw[4]  = (uint8_t)(info.rom_version & 0xFFu);
        raw[5]  = (uint8_t)((info.rom_version >> 8) & 0xFFu);
        raw[6]  = (uint8_t)((info.rom_version >> 16) & 0xFFu);
        raw[7]  = (uint8_t)((info.rom_version >> 24) & 0xFFu);
        raw[8]  = (uint8_t)(info.flash_size & 0xFFu);
        raw[9]  = (uint8_t)((info.flash_size >> 8) & 0xFFu);
        raw[10] = (uint8_t)((info.flash_size >> 16) & 0xFFu);
        raw[11] = (uint8_t)((info.flash_size >> 24) & 0xFFu);
        raw[12] = (uint8_t)(info.page_size & 0xFFu);
        raw[13] = (uint8_t)((info.page_size >> 8) & 0xFFu);
        raw[14] = ok ? (info.openrig_installed & 1u) : 0u;
        raw[15] = 0u;
        uint8_t syx[32];
        int o = 0;
        syx[o++] = 0xF0u; syx[o++] = 0x7Du; syx[o++] = 0x4Eu; syx[o++] = 0x32u;
        syx[o++] = 0x68u;
        o += pack7_bytes(raw, 16, syx + o);
        syx[o++] = 0xF7u;
        usb_midi_flush_tx(100u);
        usb_midi_send_sysex(syx, o);
    } else if (cmd == 0x41u) { /* FLASH_RO_SHA256: double-pass full-chip hardware SHA-256 verification */
        g_backup_led_mode = 1u;
        g_backup_led_ticks = 600u;
        backup_led_render(); /* latch steady flat-DC blue indicator once before QSPI read */
        uint8_t sha1[32], sha2[32];
        memset(sha1, 0, sizeof(sha1));
        memset(sha2, 0, sizeof(sha2));
        uint8_t status = 1u;
        uint8_t tried_mask = 0u;
        uint8_t fail_stage = 0u;
        uint32_t diff_off = 0xFFFFFFFFu, diff_w1 = 0u, diff_w2 = 0u;
        codec_pause_for_flash(); /* SAI off; block I2C on shared SD_B1_10/11 (issue #3) */
        if (qspi_ensure_ready()) {
            /* Escalate through up to 4 progressively safer read modes:
             *   0 = ROM SFDP Quad (skipped automatically at init if Winbond/GD SR2.QE == 0)
             *   1 = 1-1-1 Fast Read (0x0B/0x0C), DQS loopback, SD_B1_10/11 held HIGH
             *   2 = 1-1-1 Standard Read (0x03/0x13, 0 dummy), internal loopback, PODF=/8, SD_B1_10/11 HIGH
             *   3 = 1-1-1 Standard Read (0x03/0x13, 0 dummy), DQS loopback, PODF=/8, SD_B1_10/11 HIGH
             * Each mode runs a ~0.2 s 256 KB quick double-read probe before committing to a full
             * 2x chip SHA-256 pass so an unstable mode escalates immediately instead of burning time. */
            uint8_t start_mode = qspi_ro_get_mode();
            /* Winbond EF7018 with QE=1 still failed Quad+AHB at 0x0014052C - prefer 1-bit + HOLD high. */
            if (start_mode == QSPI_MODE_QUAD) {
                const qspi_ro_info_t *qi = qspi_ro_get_info();
                if (qi && qi->jedec_mfg == 0xEFu && qi->jedec_type == 0x70u && qi->jedec_cap == 0x18u) {
                    start_mode = QSPI_MODE_1BIT_FAST;
                }
            }
            for (uint8_t m = start_mode; m < QSPI_MODE_COUNT; m++) {
                if (m != qspi_ro_get_mode()) {
                    if (!qspi_ro_set_mode(m)) {
                        fail_stage |= (uint8_t)(1u << m);
                        continue;
                    }
                    qspi_save_pins();
                }
                tried_mask |= (uint8_t)(1u << m);
                uint32_t doff = 0xFFFFFFFFu, w1 = 0u, w2 = 0u;
                if (!qspi_ro_quick_probe(&doff, &w1, &w2)) {
                    fail_stage |= (uint8_t)(1u << m);
                    if (doff != 0xFFFFFFFFu) { diff_off = doff; diff_w1 = w1; diff_w2 = w2; }
                    status = 2u;
                    qspi_tx_keepalive();
                    continue;
                }
                /* Full-chip hash uses per-sector double-read (issue #3 / EF7018): the 256 KB
                 * probe can pass while a later region is flaky across two blind SHA passes. */
                const qspi_ro_info_t *qi_p = qspi_ro_get_info();
                uint32_t total_sec = (qi_p && qi_p->flash_size > 0u) ? (qi_p->flash_size / 4096u) : 0u;
                memset(sha1, 0, sizeof(sha1));
                memset(sha2, 0, sizeof(sha2));
                doff = 0xFFFFFFFFu; w1 = 0u; w2 = 0u;
                sha_prog_begin(1u, m, total_sec);
                if (!qspi_ro_sha256_all_stable(sha1, qspi_tx_keepalive, &doff, &w1, &w2)) {
                    sha_prog_end();
                    fail_stage |= (uint8_t)(1u << (m + 4u));
                    if (doff != 0xFFFFFFFFu) { diff_off = doff; diff_w1 = w1; diff_w2 = w2; }
                    status = 2u;
                    qspi_tx_keepalive();
                    continue;
                }
                doff = 0xFFFFFFFFu; w1 = 0u; w2 = 0u;
                sha_prog_begin(2u, m, total_sec);
                if (!qspi_ro_sha256_all_stable(sha2, qspi_tx_keepalive, &doff, &w1, &w2)) {
                    sha_prog_end();
                    fail_stage |= (uint8_t)(1u << (m + 4u));
                    if (doff != 0xFFFFFFFFu) { diff_off = doff; diff_w1 = w1; diff_w2 = w2; }
                    status = 2u;
                    qspi_tx_keepalive();
                    continue;
                }
                sha_prog_end();
                if (memcmp(sha1, sha2, 32u) == 0) {
                    status = 0u;
                    break;
                }
                fail_stage |= (uint8_t)(1u << (m + 4u));
                status = 2u;
            }
        }
        if (status != 0u) {
            g_backup_led_mode = 0u;
            qspi_ro_pack_diag(sha1, FW_VERSION_MAJOR, FW_VERSION_MINOR, FW_VERSION_PATCH,
                              tried_mask, fail_stage, diff_off, diff_w1, diff_w2);
        }
        codec_resume_after_flash();
        uint8_t syx[52];
        int o = 0;
        syx[o++] = 0xF0u; syx[o++] = 0x7Du; syx[o++] = 0x4Eu; syx[o++] = 0x32u;
        syx[o++] = 0x69u;
        syx[o++] = status;
        o += pack7_bytes(sha1, 32, syx + o);
        syx[o++] = 0xF7u;
        usb_midi_flush_tx(100u);
        usb_midi_send_sysex(syx, o);
    } else if (cmd == 0x42u && plen >= 7) { /* FLASH_RO_READ_CHUNK: <off_5B> <len_hi7> <len_lo7> (up to 512B) */
        uint32_t off = unpack_u32_5(p);
        uint32_t len = ((uint32_t)(p[5] & 0x7Fu) << 7) | (uint32_t)(p[6] & 0x7Fu);
        (void)qspi_ensure_ready();
        send_flash_chunk_reply(off, len);
    } else if (cmd == 0x43u && plen >= 6) { /* FLASH_RO_READ_BURST: <off_5B> <count 1..16 x 512B> */
        uint32_t off = unpack_u32_5(p);
        uint32_t cnt = p[5] & 0x7Fu;
        if (cnt < 1u) cnt = 1u;
        if (cnt > 16u) cnt = 16u;
        (void)qspi_ensure_ready();
        const qspi_ro_info_t *qi = qspi_ro_get_info();
        g_backup_led_mode = 2u;
        g_backup_led_ticks = 300u; /* 3s watchdog */
        for (uint32_t k = 0; k < cnt; k++) {
            uint32_t coff = off + k * 512u;
            if (!qi->ready || coff >= qi->flash_size) break;
            uint32_t clen = qi->flash_size - coff;
            if (clen > 512u) clen = 512u;
            g_backup_pct = (uint8_t)((((coff + clen) >> 8) * 100u) / ((qi->flash_size >> 8) ? (qi->flash_size >> 8) : 1u));
            backup_led_render();
            send_flash_chunk_reply(coff, clen);
        }
    } else if (cmd == 0x44u && plen >= 1) { /* FLASH_BACKUP_DONE: <0=steady green done, 1=cancel/off> */
        if (p[0] == 0u) {
            g_backup_led_mode = 3u;
            g_backup_led_ticks = 150u; /* 1.5s steady green confirmation */
            backup_led_render();
        } else {
            g_backup_led_mode = 0u;
            g_backup_led_ticks = 0u;
        }
    } else if (cmd == 0x45u) { /* FLASH_WRITE_BEGIN: "ORFW" <start_5B> <total_5B> */
        uint8_t status = 1u;
        g_fw_unlocked = 0u;
        if (plen >= 14 &&
            p[0] == 0x4Fu && p[1] == 0x52u && p[2] == 0x46u && p[3] == 0x57u) {
            uint32_t start = unpack_u32_5(p + 4);
            uint32_t total = unpack_u32_5(p + 9);
            if (qspi_ensure_ready()) {
                const qspi_ro_info_t *qi = qspi_ro_get_info();
                if ((start & 0xFFFu) == 0u &&
                    total > 0u &&
                    start < qi->flash_size &&
                    total <= (qi->flash_size - start)) {
                    g_fw_unlocked = 1u;
                    g_fw_start = start;
                    g_fw_total = total;
                    g_fw_done_bytes = 0u;
                    memset(g_fw_sec_buf, 0xFF, sizeof(g_fw_sec_buf));
                    g_backup_led_mode = 2u;
                    g_backup_pct = 0u;
                    g_backup_led_ticks = 600u;
                    backup_led_render();
                    status = 0u;
                }
            }
        }
        uint8_t ack[7] = { 0xF0u, 0x7Du, 0x4Eu, 0x32u, 0x6Bu, status, 0xF7u };
        usb_midi_flush_tx(100u);
        usb_midi_send_sysex(ack, sizeof(ack));
        usb_midi_flush_tx(100u);
    } else if (cmd == 0x46u && plen >= 3) { /* FLASH_WRITE_CHUNK: <sec_off_hi7> <sec_off_lo7> <7-bit groups...> */
        if (g_fw_unlocked) {
            uint32_t sec_off = ((uint32_t)(p[0] & 0x7Fu) << 7) | (uint32_t)(p[1] & 0x7Fu);
            int i = 2;
            while (i < plen) {
                uint8_t msbs = p[i++];
                for (int k = 0; k < 7 && i < plen; k++) {
                    uint8_t b = (uint8_t)((p[i++] & 0x7Fu) | (((msbs >> k) & 1u) << 7));
                    if (sec_off < sizeof(g_fw_sec_buf)) {
                        g_fw_sec_buf[sec_off++] = b;
                    }
                }
            }
            g_backup_led_ticks = 600u;
        }
    } else if (cmd == 0x47u) { /* FLASH_WRITE_COMMIT_SECTOR: <flash_off_5B> <len_hi7> <len_lo7> <crc32_5B> */
        uint8_t status = 3u; /* 3 = not unlocked */
        if (g_fw_unlocked) {
            if (plen < 12) {
                status = 4u; /* 4 = invalid args/range */
            } else {
                uint32_t flash_off    = unpack_u32_5(p);
                uint32_t slen         = ((uint32_t)(p[5] & 0x7Fu) << 7) | (uint32_t)(p[6] & 0x7Fu);
                uint32_t expected_crc = unpack_u32_5(p + 7);
                uint32_t aligned_end  = g_fw_start + ((g_fw_total + 4095u) & ~4095u);
                if (slen == 0u || slen > 4096u ||
                    (flash_off & 0xFFFu) != 0u ||
                    flash_off < g_fw_start ||
                    flash_off > (aligned_end - 4096u)) {
                    status = 4u;
                } else if (qspi_crc32(g_fw_sec_buf, slen) != expected_crc) {
                    status = 1u; /* 1 = CRC32 mismatch */
                } else {
                    int res = qspi_write_sector_verified(flash_off, g_fw_sec_buf, slen);
                    if (res == 2)      status = 5u; /* 5 = skipped identical */
                    else if (res == 1) status = 0u; /* 0 = written + verified */
                    else               status = 2u; /* 2 = flash write/verify error */

                    if (status == 0u || status == 5u) {
                        g_fw_done_bytes += slen;
                        uint32_t done_bytes = (g_fw_done_bytes > g_fw_total) ? g_fw_total : g_fw_done_bytes;
                        uint32_t pct;
                        if (g_fw_total >= 4096u) {
                            pct = ((done_bytes >> 8) * 100u) / (g_fw_total >> 8);
                        } else {
                            pct = (done_bytes * 100u) / g_fw_total;
                        }
                        if (pct > 100u) pct = 100u;
                        g_backup_pct = (uint8_t)pct;
                        g_backup_led_ticks = 600u;
                        backup_led_render();
                        memset(g_fw_sec_buf, 0xFF, sizeof(g_fw_sec_buf));
                    }
                }
            }
        }
        uint8_t ack[7] = { 0xF0u, 0x7Du, 0x4Eu, 0x32u, 0x6Cu, status, 0xF7u };
        usb_midi_flush_tx(100u);
        usb_midi_send_sysex(ack, sizeof(ack));
        usb_midi_flush_tx(100u);
    } else if (cmd == 0x48u && plen >= 1) { /* FLASH_WRITE_END: <action: 0=verify, 1=verify+persist+reboot, 2=verify_all+reboot, 3=abort> */
        uint8_t action = p[0] & 0x7Fu;
        g_fw_unlocked = 0u;
        uint8_t sha[32];
        memset(sha, 0, sizeof(sha));
        uint8_t status = 1u;
        int ok = 0;

        if (action == 3u) {
            g_backup_led_mode = 0u;
            g_backup_led_ticks = 0u;
            status = 0u;
        } else if (action <= 2u) {
            g_backup_led_mode = 1u;
            g_backup_led_ticks = 600u;
            backup_led_render(); /* steady flat-DC blue indicator during post-write SHA-256 verify */
            if (qspi_ensure_ready()) {
                if (action == 2u) {
                    const qspi_ro_info_t *qi_p = qspi_ro_get_info();
                    uint32_t total_steps = (qi_p && qi_p->flash_size > 0u) ? (qi_p->flash_size / 16384u) : 0u;
                    sha_prog_begin(1u, qspi_ro_get_mode(), total_steps);
                    ok = qspi_ro_sha256_all(sha, qspi_tx_keepalive);
                    sha_prog_end();
                } else {
                    ok = qspi_sha256_range(g_fw_start, g_fw_total, sha, qspi_tx_keepalive);
                }
                if (action == 1u && ok) {
                    uint8_t prev_mode = qspi_ro_get_mode();
                    if (qspi_ro_init(NULL)) {
                        if (prev_mode != QSPI_MODE_QUAD) (void)qspi_ro_set_mode(prev_mode);
                        qspi_save_pins();
                        /* First-time OpenRig install over stock firmware: initialize flash preset
                         * bank from RAM. Updating an existing OpenRig install ONLY writes firmware
                         * sectors 0x00000..0x38000 — NEVER overwrite an existing CRC-valid preset
                         * bank at 0x100000/0x110000 with volatile RAM! */
                        if (!persist_flash_pool_valid()) {
                            (void)persist_save_to_flash();
                        }
                    }
                    /* Restore AK4619VN I2C pins so live audio/input trim resumes immediately without reboot! */
                    codec_restore_i2c_pins();
                }
            }
            status = ok ? 0u : 1u;
            if (!ok) {
                g_backup_led_mode = 0u;
                g_backup_led_ticks = 0u;
            } else if (action == 0u || action == 1u) {
                /* Steady green confirmation (1.5s) then return directly to live preset LEDs & audio!
                 * Never call SCB_AIRCR after Install OpenRig (action==1), because if SRC_SBMR2 latched
                 * SDP mode at POR, soft-reset falls right back into blue-LED SDP mode instead of playing. */
                g_backup_led_mode = 3u;
                g_backup_led_ticks = 150u;
                backup_led_render();
            }
        }

        uint8_t syx[52];
        int o = 0;
        syx[o++] = 0xF0u; syx[o++] = 0x7Du; syx[o++] = 0x4Eu; syx[o++] = 0x32u;
        syx[o++] = 0x6Du;
        syx[o++] = status;
        o += pack7_bytes(sha, 32, syx + o);
        syx[o++] = 0xF7u;
        usb_midi_flush_tx(200u);
        usb_midi_send_sysex(syx, o);
        usb_midi_flush_tx(300u);

        if (action == 2u && ok) {
            /* Restore Stock: brief steady green confirmation + USB cushion before rebooting */
            g_backup_led_mode = 3u;
            backup_led_render();
            board_delay_ms(250);
            board_reboot_to_sdp();
        }
    } else if (cmd == 0x49u) { /* FLASH_GET_FCB: send 512-byte NXP ROM-verified FCB in two 256B 0x6E replies */
        if (qspi_ensure_ready()) {
            const uint8_t *fcb = qspi_get_fcb_512();
            uint8_t syx[312];
            for (uint8_t part = 0u; part < 2u; part++) {
                int o = 0;
                syx[o++] = 0xF0u; syx[o++] = 0x7Du; syx[o++] = 0x4Eu; syx[o++] = 0x32u;
                syx[o++] = 0x6Eu;
                syx[o++] = part;
                o += pack7_bytes(fcb + (uint32_t)part * 256u, 256, syx + o);
                syx[o++] = 0xF7u;
                usb_midi_flush_tx(200u);
                usb_midi_send_sysex(syx, o);
                usb_midi_flush_tx(200u);
            }
        } else {
            uint8_t err[7] = { 0xF0u, 0x7Du, 0x4Eu, 0x32u, 0x6Eu, 0x7Fu, 0xF7u };
            usb_midi_flush_tx(100u);
            usb_midi_send_sysex(err, sizeof(err));
        }
    } else if (cmd == 0x05u && plen >= 3) { /* GPIO_PROBE: <group> <pin> <value>
         * group 0 = AD_B0 (GPIO1, pin 0-15,  mux base 0x0BC)
         * group 1 = B0    (GPIO2, pin 0-15,  mux base 0x13C)
         * group 2 = B1    (GPIO2, pin 16-31, mux base 0x17C, gpio_pin = pin+16)
         * group 3 = SD_B0 (GPIO3, pin 12-17, mux base 0x1BC, gpio_pin = pin+12)
         * group 4 = SD_B1 (GPIO3, pin 0-11,  mux base 0x1D4)
         * value: 0=LOW, 1=HIGH, 2=restore (input, hi-Z) */
        static const uint16_t mux_base[] = { 0x0BCu, 0x13Cu, 0x17Cu, 0x1BCu, 0x1D4u, 0x0FCu };
        static const uint8_t  gpio_port[] = { 0, 1, 1, 2, 2, 0 };
        static const uint8_t  pin_off[]   = { 0, 0, 16, 12, 0, 16 };
        uint8_t grp = p[0] & 0x07u;
        uint8_t pin_idx = p[1] & 0x1Fu;
        uint8_t val = p[2] & 0x03u;
        if (grp > 5u) grp = 5u;
        volatile uint32_t *mux_reg = (volatile uint32_t *)(0x401F8000u + mux_base[grp] + pin_idx * 4u);
        uint8_t gpio_pin = pin_idx + pin_off[grp];
        volatile uint32_t *dr, *gdir;
        if (gpio_port[grp] == 0)      { dr = &GPIO1_DR; gdir = &GPIO1_GDIR; }
        else if (gpio_port[grp] == 1)  { dr = &GPIO2_DR; gdir = &GPIO2_GDIR; }
        else                           { dr = &GPIO3_DR; gdir = &GPIO3_GDIR; }
        uint32_t mask = 1u << gpio_pin;
        if (val == 2u) {
            *gdir &= ~mask;
            *mux_reg = 0x05u; /* ALT5=GPIO but input (hi-Z) */
        } else {
            *mux_reg = 0x05u; /* ALT5 = GPIO */
            *gdir |= mask;
            if (val) *dr |= mask; else *dr &= ~mask;
        }
        uint8_t readback = (*dr & mask) ? 1u : 0u;
        uint8_t ack[10] = { 0xF0, 0x7D, 0x4E, 0x32, 0x45, grp, pin_idx, val, readback, 0xF7 };
        usb_midi_send_sysex(ack, sizeof(ack));
    } else if (cmd == 0x06u && plen >= 1) { /* LED_SET: <color_idx> [duration_hi7 duration_lo7]
         * color_idx 0-6 sets all LEDs to palette color. 7 = release override (back to normal).
         * duration: 0 = hold until released, >0 = auto-release after N×10ms */
        uint8_t cidx = p[0] & 0x07u;
        if (cidx == 7u) {
            g_led_override_active = 0;
            g_led_override_ticks = 0;
        } else {
            uint16_t dur = 0u;
            if (plen >= 3) dur = (uint16_t)(((p[1] & 0x7Fu) << 7) | (p[2] & 0x7Fu));
            g_led_override_color = cidx;
            g_led_override_ticks = dur;
            g_led_override_active = 1;
            for (int l = 0; l < 4; l++) board_led_color_idx(l, cidx);
        }
        uint8_t ack[8] = { 0xF0, 0x7D, 0x4E, 0x32, 0x46, cidx, g_led_override_active, 0xF7 };
        usb_midi_send_sysex(ack, sizeof(ack));
    } else if (cmd == 0x07u) { /* GPIO_READ_ALL: dump GPIO1..5 PSR + latched XOR (if p[0]==1, reset latch) */
        if (plen >= 1 && p[0] == 1u) {
            g_gpio_prev[0] = GPIO1_PSR; g_gpio_prev[1] = GPIO2_PSR; g_gpio_prev[2] = GPIO3_PSR;
            g_gpio_prev[3] = GPIO4_PSR; g_gpio_prev[4] = GPIO5_PSR;
            for (int w = 0; w < 5; w++) g_gpio_xor_latch[w] = 0u;
            g_gpio_latch_init = 1u;
        }
        uint32_t words[10] = {
            GPIO1_PSR, GPIO2_PSR, GPIO3_PSR, GPIO4_PSR, GPIO5_PSR,
            g_gpio_xor_latch[0], g_gpio_xor_latch[1], g_gpio_xor_latch[2], g_gpio_xor_latch[3], g_gpio_xor_latch[4]
        };
        board_controls_t c;
        board_read_controls(&c);
        uint8_t out[6 + 10 * 8 + 2];
        int k = 0;
        out[k++] = 0xF0; out[k++] = 0x7D; out[k++] = 0x4E; out[k++] = 0x32; out[k++] = 0x47;
        out[k++] = (uint8_t)((c.stomp_pressed & 1u) | ((c.alt_pressed & 1u) << 1));
        for (int w = 0; w < 10; w++) {
            uint32_t v = words[w];
            for (int n = 7; n >= 0; n--) out[k++] = (uint8_t)((v >> (n * 4)) & 0x0Fu);
        }
        out[k++] = 0xF7;
        usb_midi_send_sysex(out, k);
    } else if (cmd == 0x51u) { /* USB_AUDIO (v1.3.53): [<0 UAC2 | 1 UAC1 | 2 clear stats>]; reply 0x58 */
        if (plen >= 1 && p[0] <= USB_AUDIO_UAC1 && p[0] != usb_dev_audio_mode()) {
            usb_dev_set_audio_mode(p[0]);
            (void)persist_save_header_settings();
            send_usb_audio_report();
            g_usb_reattach = 1u; /* main loop: unplug and re-plug so the host meets the new device */
            return;
        }
        if (plen >= 1 && p[0] == 2u) {
            if (usb_dev_uac2_available()) usb_uac2_stats_clear();
            dsp_usb_out_events_clear();
        }
        send_usb_audio_report();
    } else if (cmd == 0x08u) { /* USB_DIAG: dump USB audio RX/TX stats + ENDPTSTATUS + usb_rx_peak16 */
        const usb_stats_t *us = usb_dev_stats();
        dsp_state_t *st = dsp_state();
        uint32_t words[10] = {
            us->audio_out_active, us->audio_in_active, us->audio_rx_pkts, us->audio_tx_pkts,
            us->last_aud_out_len, us->last_aud_out_tok, us->aud_out_reheals,
            USB1_ENDPTSTATUS, st->usb_rx_frames, st->usb_rx_peak16
        };
        st->usb_rx_peak16 = 0u;
        uint8_t out[6 + 10 * 8 + 2];
        int k = 0;
        out[k++] = 0xF0; out[k++] = 0x7D; out[k++] = 0x4E; out[k++] = 0x32; out[k++] = 0x48;
        out[k++] = (uint8_t)(st->usb_reamp & 1u);
        for (int w = 0; w < 10; w++) {
            uint32_t v = words[w];
            for (int n = 7; n >= 0; n--) out[k++] = (uint8_t)((v >> (n * 4)) & 0x0Fu);
        }
        out[k++] = 0xF7;
        usb_midi_send_sysex(out, k);
    } else if (cmd == 0x7Fu && plen >= 3 && p[0] == 0x53u && p[1] == 0x44u && p[2] == 0x50u) {
        /* REBOOT TO SDP ("SDP") */
        board_reboot_to_sdp();
    } else if (cmd == 0x7Fu && plen >= 3 && p[0] == 0x52u && p[1] == 0x55u && p[2] == 0x4Eu) {
        /* RUN INSTALLED ("RUN", v1.3.41): leave a RAM boot for the firmware in flash */
        board_reboot_to_flash();
    }
}

/* One OpenRig SysEx from the USB host: F0 7D 4E 32 <cmd> <payload> F7. The gate answers what the
 * session's role may not run (controller_proto.h); a host that isn't the editor edits like the
 * pedal's own controls do (g_midi_from_controller), so autosave keeps its edits, and what it changes
 * itself is not reported back to it. */
COLD_TEXT static void handle_sysex(const uint8_t *buf, int len) {
    if (len < 6) return;
    if (buf[0] != 0xF0u || buf[1] != 0x7Du || buf[2] != 0x4Eu || buf[3] != 0x32u) return;
    uint8_t cmd = buf[4];
    int plen = len - 6; /* payload bytes between cmd and F7 */
    const uint8_t *p = &buf[5];

    proto_on_rx(&g_proto, g_ui_tick);
    uint8_t verdict = proto_gate(cmd, plen, g_proto.role, proto_busy());
    if (verdict == PROTO_GATE_IGNORE) return;
    if (verdict != 0u) {
        proto_send_error(cmd, verdict);
        return;
    }
    if (g_proto.role == PROTO_ROLE_EDITOR) {
        if (!handle_proto_cmd(cmd, p, plen)) handle_sysex_cmd(cmd, p, plen);
        return;
    }
    int edits_blocks = proto_cmd_edits_blocks(cmd);
    if (edits_blocks && g_proto.blocks_dirty) proto_report_blocks(1); /* the pedal's changes first */
    uint8_t was = g_midi_from_controller;
    g_midi_from_controller = 1u;
    if (!handle_proto_cmd(cmd, p, plen)) handle_sysex_cmd(cmd, p, plen);
    g_midi_from_controller = was;
    if (edits_blocks && g_proto.role != PROTO_ROLE_EDITOR) proto_report_blocks(0); /* not echoed */
}

static void sysex_push(uint8_t b) {
    if (b == 0xF0u) {
        g_in_sysex = 1;
        g_sysex_ovf = 0;
        g_sysex_len = 0;
        g_sysex_buf[g_sysex_len++] = b;
    } else if (g_in_sysex) {
        if (b == 0xF7u) {
            if (!g_sysex_ovf && g_sysex_len < (int)sizeof(g_sysex_buf)) {
                g_sysex_buf[g_sysex_len++] = b;
                /* Editor, backup and preset commands run from SDRAM. SDP reboot
                 * stays here so a failed memory start can still be replaced. */
                if (!cold_code_ready()) {
                    /* Editor commands live in SDRAM. SDP reboot stays here so a
                     * failed copy can still be replaced. Power-cycle also returns
                     * the installed firmware. */
                    if (sysex_is_sdp_reboot(g_sysex_buf, g_sysex_len)) board_reboot_to_sdp();
                } else {
                    uint8_t mmc = midi_mmc_cmd(g_sysex_buf, g_sysex_len);
                    if (mmc) {
                        /* An MMC command from the computer (a DAW's transport): the MIDI map, like a
                         * Note or CC from the computer (v1.3.47). */
                        midi_map_msg_t m;
                        midi_map_mmc_msg(mmc, &m);
                        dispatch_midi_map(&m);
                    } else {
                        handle_sysex(g_sysex_buf, g_sysex_len);
                    }
                }
            }
            g_in_sysex = 0;
            g_sysex_ovf = 0;
            g_sysex_len = 0;
        } else if (g_sysex_len < (int)sizeof(g_sysex_buf) - 1) {
            g_sysex_buf[g_sysex_len++] = b;
        } else {
            g_sysex_ovf = 1; /* Reject truncated huge foreign SysEx cleanly! */
        }
    }
}

COLD_TEXT static void apply_out_lim_param(uint8_t param, uint8_t val) {
    dsp_state_t *st = dsp_state();
    uint8_t en   = (param == PARAM_OUT_LIM_EN)   ? ((val >= 64u) ? 1u : 0u) : st->out_lim_en;
    uint8_t ceil = (param == PARAM_OUT_LIM_CEIL) ? (val & 0x7Fu)            : st->out_lim_ceil_cc;
    if (en == st->out_lim_en && ceil == st->out_lim_ceil_cc) return;
    dsp_set_out_limiter(en, ceil);
    /* Debounced header flash save (~1 s quiet after slider drag) so tweaking is glitch-free. */
    g_bpm_save_tick = g_ui_tick + 100u;
    g_bpm_save_due  = 1u;
}

/* Output modes (v1.3.51, out_route.h). A Global value or the playback mix changed -> saved to the
 * header (a preset's own mode is saved with the preset, like any edit). */
COLD_TEXT static void apply_route_param(uint8_t param, uint8_t val) {
    dsp_state_t *st = dsp_state();
    uint8_t ug = st->out_usb_g, hg = st->out_hp_g, mix = st->hp_mix_usb;
    uint8_t b = st->route_mode;
    switch (param) {
    case PARAM_ROUTE: { /* >= 96 test riff on; below: riff off, else (riff already off) old route */
        uint8_t was = st->test_riff;
        st->test_riff = (param_route_from_value(val) == 2u) ? 1u : 0u;
        if (!st->test_riff && !was) b = out_route_set_legacy(b, param_route_from_value(val), &ug, &hg);
        break;
    }
    case PARAM_OUT_USB:     b = out_route_set_mode(b, OUT_USB, val & 3u, &ug); break;
    case PARAM_OUT_HP:      b = out_route_set_mode(b, OUT_HP, val & 3u, &hg); break;
    case PARAM_OUT_USB_OWN: b = out_route_set_own(b, OUT_USB, val >= 64u, ug); break;
    case PARAM_OUT_HP_OWN:  b = out_route_set_own(b, OUT_HP, val >= 64u, hg); break;
    default:                mix = (val >= 64u) ? 1u : 0u; break;
    }
    st->route_mode = b;
    if (ug != st->out_usb_g || hg != st->out_hp_g || mix != st->hp_mix_usb) {
        st->out_usb_g = ug;
        st->out_hp_g = hg;
        st->hp_mix_usb = mix;
        (void)persist_save_header_settings();
    }
}

/* Sets one pedal parameter (param_sysex.h): from OpenRig (SysEx 0x26 SET_PARAM) or a mapping
 * (MM_ACT_SET_KNOB_CC). Before v1.3.46 any CC 14..36 on any channel landed here too. */
COLD_TEXT static void apply_param(uint8_t param, uint8_t val) {
    dsp_state_t *st = dsp_state();
    if ((param >= PARAM_GAIN && param <= PARAM_TREBLE) || param == PARAM_ROUTE || param == PARAM_COLOR
        || (param >= PARAM_OUT_USB && param <= PARAM_OUT_HP_OWN)
        || (param == PARAM_VOLUME && !st->vol_follow_knob)) controller_edit();
    switch (param) {
    case 14: st->gain       = cc_to_f(val); dsp_sync_legacy_knobs_to_fx(); pedal_ui_flash_led(LED_ALT,  10u); break;
    case 15: st->bass       = cc_to_f(val); dsp_sync_legacy_knobs_to_fx(); pedal_ui_flash_led(LED_BASS, 10u); break;
    case 16: st->mid        = cc_to_f(val); dsp_sync_legacy_knobs_to_fx(); pedal_ui_flash_led(LED_MID,  10u); break;
    case 17: st->treble     = cc_to_f(val); dsp_sync_legacy_knobs_to_fx(); pedal_ui_flash_led(LED_TREB, 10u); break;
    case 18: st->volume     = cc_to_f(val); pedal_ui_flash_led(LED_ALT, 10u); break;
    case 19: st->bypass     = (val >= 64u) ? 1u : 0u; break;
    case 20: apply_route_param(param, val); break;
    case 21: st->color_idx       = val & 7u; break;
    case 22: st->usb_reamp       = (val >= 64u) ? 1u : 0u; break;
    case 23: st->vol_follow_knob = (val >= 64u) ? 1u : 0u; break;
    case 24: {
        st->hp_boost_cc = val;
        uint8_t steps = (uint8_t)(((uint32_t)val * 24u + 63u) / 127u);
        codec_set_hp_boost_steps(steps);
        break;
    }
    case 25: dsp_set_input_trim_cc(val); break;
    case 26:
        st->stomp_mode = param_stomp_mode_from_value(val);
        break;
    case 27: st->ab_slot_a  = val & 0x0Fu; break;
    case 28: st->ab_slot_b  = val & 0x0Fu; break;
    case 29: st->trails_en     = (val >= 64u) ? 1u : 0u; break;
    case 30: tuner_set_active(val >= 64u ? 1 : 0); send_tuner_sysex(); break;
    case 31: st->tuner_hold_en = (val >= 64u) ? 1u : 0u; break;
    case 32: st->tuner_mute    = (val >= 64u) ? 1u : 0u; break;
    case 33: freeze_set_trigger(val >= 64u ? 1 : 0); break;
    case 34: st->stomp_hold_action = (val >= 64u) ? 1u : 0u; (void)persist_save_header_settings(); break;
    case 35: if (val < FX_NUM_BLOCKS) st->pb_focus = val; break;
    case 36:
        if (val >= 64u) st->fx_tone.flags |= FX_TONE_FLAG_KILL_DRY;
        else            st->fx_tone.flags &= (uint8_t)~FX_TONE_FLAG_KILL_DRY;
        send_fx_state_reply();
        break;
    case 37: case 38: case 39: case 40: case 41: apply_route_param(param, val); break;
    case 42: case 43: apply_out_lim_param(param, val); break;
    default: break;
    }
}

static int mapping_state(const midi_map_entry_t *e);

/* arg1 bit of an on/off entry (v1.3.46, MM_ARG1_BY_VALUE in midi_map.h): follow the value (127 / Note On = on,
 * 0 / Note Off = off) instead of flipping on every press, for latching switches. Set by OpenRig per mapping. */
static int mm_by_value(const midi_map_entry_t *e) {
    switch (e->action) {
    case MM_ACT_TOGGLE_BYPASS: case MM_ACT_TOGGLE_TUNER: case MM_ACT_TOGGLE_TRAILS: case MM_ACT_TOGGLE_FX:
    case MM_ACT_TOGGLE_SPLIT: case MM_ACT_TOGGLE_KILL_DRY: case MM_ACT_TOGGLE_AUTOSAVE:
    case MM_ACT_LOOPER_REVERSE: case MM_ACT_LOOPER_HALF:
        return (e->arg1 & MM_ARG1_BY_VALUE) != 0u;
    default:
        return 0;
    }
}

/* Only on incoming MIDI: SDRAM code (v1.3.46, room for the Feedbacker in OCRAM) */
COLD_TEXT static void run_midi_mapping(const midi_map_entry_t *e, uint8_t val, int pressed) {
    dsp_state_t *st = dsp_state();
    switch (e->action) {
    case MM_ACT_SET_FX_PARAM:
        dsp_set_fx_param(e->arg0, e->arg1, val);
        controller_edit();
        return;
    case MM_ACT_SET_KNOB_CC:
        apply_param(e->arg0, val);
        return;
    case MM_ACT_SET_SPLIT_BLEND:
        st->split.blend_cc = val & 0x7Fu;
        controller_edit();
        return;
    case MM_ACT_FREEZE_TRIGGER:
        freeze_set_trigger(pressed ? 1 : 0);
        if (pressed) pedal_ui_flash_led(LED_MID, 8u);
        return;
    case MM_ACT_LOOPER_LEVEL:
        looper_cmd(5u, e->arg0, val, g_ui_tick);
        return;
    case MM_ACT_LOOPER_TONE:
        if (e->arg1 < 3u) looper_cmd((uint8_t)(11u + e->arg1), e->arg0, val, g_ui_tick);
        return;
    default:
        if (mm_by_value(e)) {
            /* on/off by value: flip below only when it isn't already what the value says
             * ("on" as its LED shows: for Bypass, the pedal playing) */
            int now = mapping_state(e);
            if (now < 0 || now == (pressed ? 1 : 0)) return;
            break;
        }
        if (!pressed) return; /* a button release: only the mappings above use it */
        break;
    }

    switch (e->action) {
    case MM_ACT_SELECT_SLOT:
        select_slot_and_notify((int)(e->arg0 & 0x0Fu));
        return;
    case MM_ACT_TOGGLE_BYPASS:
        st->bypass = st->bypass ? 0u : 1u;
        send_param_report(PARAM_BYPASS, st->bypass ? 127u : 0u);
        if (g_proto.role == PROTO_ROLE_EDITOR) send_ping_reply();
        return;
    case MM_ACT_TOGGLE_TUNER: {
        int next = tuner_state()->active ? 0 : 1;
        tuner_set_active(next);
        send_param_report(PARAM_TUNER, next ? 127u : 0u);
        send_tuner_sysex();
        return;
    }
    case MM_ACT_TOGGLE_TRAILS:
        st->trails_en = st->trails_en ? 0u : 1u;
        send_param_report(PARAM_TRAILS, st->trails_en ? 127u : 0u);
        return;
    case MM_ACT_TOGGLE_FX: {
        uint8_t blk = e->arg0;
        if (blk < FX_NUM_BLOCKS) {
            dsp_set_fx_enable(blk, st->fx[blk].enabled ? 0u : 1u);
            controller_edit();
            send_fx_state_reply();
            pedal_ui_flash_led(LED_MID, 10u);
        }
        return;
    }
    case MM_ACT_SET_STOMP: {
        st->stomp_mode = (e->arg0 <= 4u) ? e->arg0 : 0u;
        send_param_report(PARAM_STOMP_MODE, param_stomp_mode_value(st->stomp_mode));
        return;
    }
    case MM_ACT_NEXT_SLOT:
        select_next_valid_slot();
        return;
    case MM_ACT_PREV_SLOT:
        select_prev_valid_slot();
        return;
    case MM_ACT_SAVE_SLOT:
        g_draft_mask &= (uint16_t)~(1u << (st->active_slot & 0x0Fu));
        dsp_save_params_to_slot((int)st->active_slot);
        if (g_midi_from_controller) autosave_note_saved_on_pedal(st->active_slot);
        (void)persist_save_to_flash();
        pedal_ui_flash_all(15u);
        return;
    case MM_ACT_TOGGLE_SPLIT:
        st->split.enabled = st->split.enabled ? 0u : 1u;
        controller_edit();
        send_fx_state_reply();
        pedal_ui_flash_led(LED_MID, 10u);
        return;
    case MM_ACT_TOGGLE_KILL_DRY:
        st->fx_tone.flags ^= FX_TONE_FLAG_KILL_DRY;
        controller_edit();
        send_fx_state_reply();
        pedal_ui_flash_led(LED_MID, 8u);
        return;
    case MM_ACT_LOOPER_TAP:
    case MM_ACT_LOOPER_STOP:
    case MM_ACT_LOOPER_CLEAR: {
        static const uint8_t op[3] = { 9u, 7u, 10u };
        looper_cmd(op[e->action - MM_ACT_LOOPER_TAP], e->arg0, 0u, g_ui_tick);
        looper_report_change();
        return;
    }
    case MM_ACT_TOGGLE_AUTOSAVE:
        autosave_apply_and_chase(!autosave_enabled());
        return;
    case MM_ACT_LOOPER_REVERSE:
    case MM_ACT_LOOPER_HALF:
        looper_cmd((uint8_t)(14u + (e->action - MM_ACT_LOOPER_REVERSE)), e->arg0, 2u, g_ui_tick);
        looper_report_change();
        return;
    case MM_ACT_TAP_TEMPO:
        tempo_tap_now();
        return;
    case MM_ACT_SET_BLOCK_TYPE: {
        int r = pt_switch_type(MM_ARG1_BLOCK(e->arg1), e->arg0 & 0x7Fu, 0u, 0);
        if (r == PT_OK) {
            controller_edit();
            pedal_ui_flash_led(LED_MID, 8u);
        }
        type_switch_notify(r);
        return;
    }
    default:
        return;
    }
}

static midi_press_t g_midi_presses[MIDI_PRESS_MAX]; /* buttons timed for tap / hold (midi_map.h) */

/* origin: 1 = a controller plugged into the pedal (g_midi_from_controller), also for a hold fired later */
COLD_TEXT static void run_midi_mapping_cb(const midi_map_entry_t *e, uint8_t val, int pressed, uint8_t origin, void *ctx) {
    (void)ctx;
    uint8_t was = g_midi_from_controller;
    g_midi_from_controller = origin;
    run_midi_mapping(e, val, pressed);
    g_midi_from_controller = was;
}

/* Runs every mapping that answers `m`, in map order (v1.3.46: all of them, not only the first, so a
 * control on any channel and one on its exact channel both fire). Nothing runs for a control that
 * isn't mapped: the pedal has no built-in CC or Program Change behaviour. Tap and hold mappings
 * are timed: a tap runs on the release, a hold once the button has been down 0.6 s (midi_map_dispatch). */
COLD_TEXT static void dispatch_midi_map(const midi_map_msg_t *m) {
    midi_map_dispatch(g_midi_map, g_midi_map_count, g_midi_presses, m, g_ui_tick, g_midi_from_controller, run_midi_mapping_cb, 0);
}

COLD_TEXT static void midi_press_fire(uint32_t now) {
    midi_map_tick(g_midi_map, g_midi_map_count, g_midi_presses, now, run_midi_mapping_cb, 0);
}

/* 100 Hz: hold mappings of a button down for 0.6 s (v1.3.46). Only a check while nothing is held. */
static void midi_press_tick(uint32_t now) {
    for (uint8_t k = 0; k < MIDI_PRESS_MAX; k++) {
        if (g_midi_presses[k].used && !g_midi_presses[k].held) {
            midi_press_fire(now);
            return;
        }
    }
}

static void on_midi_rx(uint8_t cin, uint8_t b0, uint8_t b1, uint8_t b2) {
    switch (cin) {
    case 0x04u: /* SysEx start or continue (3 bytes) */
        sysex_push(b0); sysex_push(b1); sysex_push(b2);
        return;
    case 0x05u: /* SysEx end (1 byte) */
        sysex_push(b0);
        return;
    case 0x06u: /* SysEx end (2 bytes) */
        sysex_push(b0); sysex_push(b1);
        return;
    case 0x07u: /* SysEx end (3 bytes) */
        sysex_push(b0); sysex_push(b1); sysex_push(b2);
        return;
    default: { /* Note, CC, Program Change: only what the MIDI map says (midi_map.h) */
        midi_map_msg_t m;
        if (midi_map_decode(cin, b0, b1, b2, &m)) dispatch_midi_map(&m);
        return;
    }
    }
}

/* ── Controller plugged into the pedal (USB host mode, v1.3.0) ── */

static uint8_t  g_fb_sent[MIDI_MAP_MAX]; /* LED value last sent per mapping, 0xFF = send again */
static uint32_t g_fb_generation;

static void controller_feedback_invalidate(void) { memset(g_fb_sent, 0xFF, sizeof(g_fb_sent)); }

static void led_confirm(uint8_t color_idx) {
    g_led_override_color  = color_idx;
    g_led_override_ticks  = 50u; /* 500 ms */
    g_led_override_active = 1u;
}

/* 1 while a controller plugged into the pedal is ready. */
static int controller_ready(void) {
    return usb_role_is_host() && usb_host_info()->midi_now > 0u;
}

/* Pedal LED cues, drawn over the normal LEDs at 100 Hz:
 *  - ALT blinks blue three times when a controller is ready;
 *  - while ALT is held with a controller ready: Bass / Mid / Treble flash green (learn mode, until a
 *    pad is bound, which shows the solid green confirmation instead);
 *  - while ALT is held after a stomp press (or with no controller): the footswitch mode in white,
 *    Bass A/B Dual, Mid Stomp Bypass, Treble Extended Cycle, all three Looper, none Pedalboard;
 *  - while the stomp switch is held: what releasing it will do (chase = next preset, reverse chase =
 *    previous preset, all blinking = bypass or the focused block, steady cyan = tuner; Looper mode
 *    shows no cue). */
/* Auto-save on / off chase on Bass / Mid / Treble (ALT keeps its own light): green runs Treble ->
 * Bass (counterclockwise, unlocking), red runs Bass -> Treble (clockwise, locking), 5 times. */
#define AUTOSAVE_CHASE_STEP_TICKS 7u                                /* 70 ms per light */
#define AUTOSAVE_CHASE_SWEEP_TICKS (4u * AUTOSAVE_CHASE_STEP_TICKS) /* 3 lights + a dark step */
#define AUTOSAVE_CHASE_TICKS (5u * AUTOSAVE_CHASE_SWEEP_TICKS)      /* 1.4 s */
static uint8_t g_autosave_chase;    /* ticks left */
static uint8_t g_autosave_chase_on; /* 1 = green (turned on), 0 = red (turned off) */

static void autosave_apply_and_chase(int enabled) {
    autosave_set_enabled(enabled);
    g_autosave_chase_on = autosave_enabled() ? 1u : 0u;
    g_autosave_chase = (uint8_t)AUTOSAVE_CHASE_TICKS;
    (void)persist_save_header_settings(); /* survives power-off (installed firmware only) */
    if (g_proto.role == PROTO_ROLE_EDITOR) send_autosave_state(); /* OpenRig shows the new setting (private 0x62) */
}

static void autosave_toggle_on_pedal(void) {
    autosave_apply_and_chase(!autosave_enabled());
}

static void autosave_chase_draw(void) {
    if (g_autosave_chase == 0u) return;
    uint32_t t = AUTOSAVE_CHASE_TICKS - g_autosave_chase;
    uint32_t step = (t % AUTOSAVE_CHASE_SWEEP_TICKS) / AUTOSAVE_CHASE_STEP_TICKS; /* 0..2 lit, 3 dark */
    int lit = -1;
    if (step < 3u) lit = g_autosave_chase_on ? (int)(LED_TREB - step) : (int)(LED_BASS + step);
    for (int l = LED_BASS; l <= LED_TREB; l++) {
        board_led_color_idx(l, (l == lit) ? (g_autosave_chase_on ? 0u /* green */ : 2u /* red */) : 7u /* off */);
    }
    g_autosave_chase--;
}

/* Writes the presets auto-save holds (edits made on the pedal) to flash, output already faded out. */
static void autosave_write(void) {
    uint16_t m = autosave_commit_begin();
    g_draft_mask &= (uint16_t)~m; /* saved now: these slots' RAM is what goes to flash */
    int ok = persist_save_to_flash();
    autosave_commit_end(ok);
    if (autosave_host_present()) send_autosave_state();
}

/* What a mapping's LED shows: 1 on, 0 off, -1 nothing (momentary or continuous functions).
 * Bypass is "on" while the pedal plays, lit like a stompbox LED. OpenRig's target_is_on()
 * (pod-midi) answers the same when the controller is plugged into the computer. */
static int mapping_state(const midi_map_entry_t *e) {
    dsp_state_t *st = dsp_state();
    switch (e->action) {
    case MM_ACT_SELECT_SLOT:   return st->active_slot == (e->arg0 & 0x0Fu);
    case MM_ACT_TOGGLE_BYPASS: return st->bypass == 0u;
    case MM_ACT_TOGGLE_TUNER:  return tuner_state()->active != 0;
    case MM_ACT_TOGGLE_TRAILS: return st->trails_en != 0u;
    case MM_ACT_TOGGLE_FX:     return (e->arg0 < FX_NUM_BLOCKS) ? (st->fx[e->arg0].enabled != 0u) : -1;
    case MM_ACT_SET_STOMP:     return st->stomp_mode == e->arg0;
    case MM_ACT_TOGGLE_SPLIT:  return st->split.enabled != 0u;
    case MM_ACT_FREEZE_TRIGGER: return freeze_is_active();
    case MM_ACT_TOGGLE_KILL_DRY: return (st->fx_tone.flags & FX_TONE_FLAG_KILL_DRY) != 0u;
    case MM_ACT_LOOPER_TAP:    return looper_loop_on((int)e->arg0);
    case MM_ACT_LOOPER_REVERSE: return looper_mode_on((int)e->arg0, 0) == 2 || (e->arg0 < 3u && looper_mode_on((int)e->arg0, 0));
    case MM_ACT_LOOPER_HALF:    return looper_mode_on((int)e->arg0, 1) == 2 || (e->arg0 < 3u && looper_mode_on((int)e->arg0, 1));
    case MM_ACT_TOGGLE_AUTOSAVE: return autosave_enabled() != 0;
    case MM_ACT_SET_BLOCK_TYPE: return cold_code_ready() ? pt_plays_type(MM_ARG1_BLOCK(e->arg1), e->arg0) : -1;
    default:                   return -1;
    }
}

/* 100 Hz: sends a mapping's LED value (its note / CC back, value = colour) whenever it changes,
 * and everything again when a controller is (re)connected. */
static void controller_feedback_tick(void) {
    if (!usb_role_is_host()) return;
    uint32_t gen = usb_host_midi_generation();
    if (gen != g_fb_generation) {
        g_fb_generation = gen;
        controller_feedback_invalidate();
    }
    for (uint8_t i = 0; i < g_midi_map_count; i++) {
        const midi_map_entry_t *e = &g_midi_map[i];
        if (!(g_midi_fb[i].flags & MM_FB_SEND) || (e->msg_type != MM_TYPE_NOTE && e->msg_type != MM_TYPE_CC)) continue;
        int on = mapping_state(e);
        if (on < 0) continue;
        uint8_t v = on ? g_midi_fb[i].on : g_midi_fb[i].off;
        if (g_fb_sent[i] == v) continue;
        uint8_t ch = (e->channel == MM_CHANNEL_ANY) ? 0u : (e->channel & 0x0Fu);
        int ok = (e->msg_type == MM_TYPE_NOTE) ? usb_host_midi_send(0x09u, (uint8_t)(0x90u | ch), e->number, v)
                                               : usb_host_midi_send(0x0Bu, (uint8_t)(0xB0u | ch), e->number, v);
        if (!ok) return; /* no controller with LEDs, or its queue is full: next tick */
        g_fb_sent[i] = v;
    }
}

/* ALT held + a controller button: that button now selects the current preset (stored on the pedal,
 * with LED feedback). A button already selecting a preset is moved to the current one; anything else
 * mapped to it stays and keeps running too. */
static void controller_learn_button(uint8_t type, uint8_t ch, uint8_t num) {
    int added;
    pedal_ui_mark_alt_learned();
    int idx = midi_map_learn_slot(g_midi_map, &g_midi_map_count, (uint8_t)MIDI_MAP_MAX, type, ch, num,
                                  dsp_state()->active_slot, &added);
    if (idx < 0) { led_confirm(2u /* red: memory full */); return; }
    if (added) memset(&g_midi_fb[idx], 0, sizeof(midi_fb_t));
    if (!(g_midi_fb[idx].flags & MM_FB_SEND)) { g_midi_fb[idx].on = 127u; g_midi_fb[idx].off = 0u; }
    g_midi_fb[idx].flags |= (uint8_t)(MM_FB_SEND | MM_FB_LEARNED);
    (void)persist_save_header_settings(); /* only firmware started from flash writes */
    controller_feedback_invalidate();
    led_confirm(0u /* green */);
}

/* The ALT + button gesture for a channel message. Returns 1 when the message belongs to it (it then
 * does nothing else). */
static int controller_learn(uint8_t cin, uint8_t b0, uint8_t b1, uint8_t b2) {
    if (!pedal_ui_alt_held()) return 0;
    uint8_t type;
    if (cin == 0x09u && b2 != 0u)      type = MM_TYPE_NOTE;
    else if (cin == 0x0Bu && b2 >= 64u) type = MM_TYPE_CC;
    else if (cin == 0x0Cu)              type = MM_TYPE_PC;
    else return 1; /* releases and fader moves while ALT is held */
    controller_learn_button(type, b0 & 0x0Fu, b1 & 0x7Fu);
    return 1;
}

static midi_mmc_rx_t g_controller_mmc; /* MMC commands from a controller plugged into the pedal */

/* Messages from a controller plugged into the pedal: handled exactly like MIDI from the computer
 * (the MIDI map, nothing built in), but channel messages and MMC commands only: a controller never
 * reaches the SysEx command set (saves, firmware, SDP). */
static void on_controller_midi(uint8_t cin, uint8_t b0, uint8_t b1, uint8_t b2) {
    if (cin >= 0x04u && cin <= 0x07u) { /* SysEx: only MMC transport commands (v1.3.47) */
        uint8_t cmd = midi_mmc_feed(&g_controller_mmc, cin, b0, b1, b2);
        if (!cmd) return;
        if (pedal_ui_alt_held()) {
            controller_learn_button(MM_TYPE_MMC, MM_CHANNEL_ANY, cmd);
            return;
        }
        midi_map_msg_t m;
        midi_map_mmc_msg(cmd, &m);
        g_midi_from_controller = 1u;
        dispatch_midi_map(&m);
        g_midi_from_controller = 0u;
        return;
    }
    if (cin < 0x08u || cin > 0x0Eu) return;
    if (controller_learn(cin, b0, b1, b2)) return;
    g_midi_from_controller = 1u;
    on_midi_rx(cin, b0, b1, b2);
    g_midi_from_controller = 0u;
}

/* Early startup: enable FPU + configure FlexRAM (256KB ITCM + 256KB DTCM) before entering C! */
__attribute__((section(".text.startup"), naked))
void _start(void) {
    __asm__ volatile(
        /* Enable CP10 + CP11 full access (FPU) + Hardware Flush-to-Zero (FZ) & Default-NaN (DN)
         * Eliminates Cortex-M7 denormal float stalls in silent reverb/IIR decay tails at 0 CPU cost! */
        "ldr r0, =0xE000ED88\n"
        "ldr r1, [r0]\n"
        "orr r1, r1, #0x00F00000\n"
        "str r1, [r0]\n"
        "dsb\n"
        "isb\n"
        "vmrs r1, fpscr\n"
        "orr  r1, r1, #0x03000000\n"
        "vmsr fpscr, r1\n"
        /* FlexRAM 0xFFAAAAAA = 128KB ITCM (0x00000000) + 384KB DTCM (0x20000000) */
        "ldr r0, =0x400AC044\n"   /* IOMUXC_GPR_GPR17 */
        "ldr r1, =0xFFAAAAAA\n"
        "str r1, [r0]\n"
        "ldr r0, =0x400AC040\n"   /* IOMUXC_GPR_GPR16 */
        "ldr r1, [r0]\n"
        "orr r1, r1, #0x07\n"     /* FLEXRAM_BANK_CFG_SEL | INIT_DTCM_EN | INIT_ITCM_EN */
        "str r1, [r0]\n"
        "dsb\n"
        "isb\n"
        /* Stack at top of 384KB DTCM (0x2005FF00) */
        "ldr sp, =0x2005FF00\n"
        "bl fw_main\n"
        "b .\n"
    );
}

void fw_main(void) {
    /* Copy .itcm (NAM A2-Lite engine!) and .data from OCRAM load image into ITCM/DTCM, zero .bss */
    uint32_t *dst = &__itcm_start, *src = &__itcm_lma;
    while (dst < &__itcm_end) *dst++ = *src++;
    dst = &__data_start; src = &__data_lma;
    while (dst < &__data_end) *dst++ = *src++;
    dst = &__bss_start;
    while (dst < &__bss_end) *dst++ = 0u;
    __asm__ volatile("dsb\nisb" ::: "memory");

    board_init_clocks_600mhz();
    board_init_io();
    /* External 16 MB SDRAM (SEMC). Failure is non-fatal: audio keeps working;
     * looper / cold-code / Acoustic Sim / Freeze / Align Delay simply stay unavailable. */
    (void)sdram_init();

    /* Boot animation: quick cyan sweep across LEDs */
    for (int l = 0; l < 4; l++) {
        board_led_set(l, 0, 1, 1);
        board_delay_ms(45);
        board_led_set(l, 0, 0, 0);
    }

    /* Init NAM A2-Lite DSP engine first so fixed SDRAM buffers (Freeze + NAM Align Delay)
     * reserve their space before looper_init() claims the rest of SDRAM. */
    dsp_init();
    looper_init();

    /* On cold QSPI boot ("FLSH" flag set by boot_stub), load persisted 16 slots directly via AHB (0 ROM calls!)
     * On RAM-only SDP boot, this returns immediately without touching FlexSPI! */
    persist_load_from_flash();
    autosave_init(g_booted_from_flash, g_boot_autosave_en, g_boot_autosave_saved);

    /* Bring up USB Composite Audio (48kHz stereo full-duplex) + USB MIDI 1.0 first (60 ms detach delay);
     * from then on usb_role switches the port to host mode when a controller is plugged in instead. */
    usb_dev_set_uac2_dsp(dsp_usb2_hooks());
    usb_role_init(dsp_on_usb_audio_rx, dsp_on_usb_audio_tx, on_midi_rx, on_controller_midi);

    /* Init onboard AKM AK4619VN audio codec + SAI1 48 kHz full-duplex (stays muted until below). */
    codec_init();

    /* Apply persisted HP Boost / Input Trim while still muted, then unmute. */
    {
        dsp_state_t *st = dsp_state();
        if (st->hp_boost_cc != 0u) {
            uint8_t steps = (uint8_t)(((uint32_t)st->hp_boost_cc * 24u + 63u) / 127u);
            codec_set_hp_boost_steps(steps);
        }
        if (st->input_trim_cc != 64u) {
            dsp_set_input_trim_cc(st->input_trim_cc);
        }
    }
    codec_unmute();

    /* Initial knob/button baseline delegated to pedal_ui */
    board_controls_t init_ctrl, cur_ctrl;
    board_read_controls(&init_ctrl);
    static const pedal_ui_host_t ui_host = {
        .send_param_report            = send_param_report,
        .send_tuner_sysex             = send_tuner_sysex,
        .send_fx_state_reply          = send_fx_state_reply,
        .select_slot_and_notify       = select_slot_and_notify,
        .select_next_valid_slot       = select_next_valid_slot,
        .select_prev_valid_slot       = select_prev_valid_slot,
        .knob_turned                  = knob_turned,
        .persist_save_header_settings = persist_save_header_settings,
        .controller_ready             = controller_ready,
        .autosave_toggle_on_pedal     = autosave_toggle_on_pedal,
        .autosave_chase_draw          = autosave_chase_draw,
        .send_looper_state            = looper_report_editor,
    };
    pedal_ui_init(&ui_host, &init_ctrl);

    uint32_t last_tick_cyc = board_cycles();
    uint32_t tick_count = 0;

    for (;;) {
        /* Pump USB continuously (0-latency Audio Isochronous + MIDI Bulk) + ~2.3 kHz RGB LED PWM */
        usb_role_poll();
        board_led_pwm_tick();
        fw_compare_step();

        /* Pump 48-frame (1 ms) hardware 1/4" Guitar ADC -> NAM A2-Lite DSP -> 1/4" Headphone DAC + USB IN */
        if (codec_rx_available() >= DSP_BLOCK_SIZE) {
            float hw_l[DSP_BLOCK_SIZE], hw_r[DSP_BLOCK_SIZE];
            float dac_l[DSP_BLOCK_SIZE], dac_r[DSP_BLOCK_SIZE];
            codec_read_48(hw_l, hw_r);
            dsp_process_hw_block(hw_l, hw_r, dac_l, dac_r);
            codec_write_48(dac_l, dac_r);
        } else {
            /* Preset-switch work, a short slice per pass, so USB is polled in between */
            dsp_background_step();
        }

        /* 100 Hz (every 10 ms = 6,000,000 cycles @ 600 MHz) control & LED update */
        uint32_t now = board_cycles();
        if ((uint32_t)(now - last_tick_cyc) >= 6000000u) {
            last_tick_cyc = now;
            tick_count++;
            g_ui_tick = tick_count;

            board_read_controls(&cur_ctrl);
            midi_press_tick(tick_count);
            controller_feedback_tick();
            tempo_tick();
            spectrum_tick(tick_count);
            {
                uint32_t cur_psr[5] = { GPIO1_PSR, GPIO2_PSR, GPIO3_PSR, GPIO4_PSR, GPIO5_PSR };
                if (!g_gpio_latch_init) {
                    for (int w = 0; w < 5; w++) { g_gpio_prev[w] = cur_psr[w]; g_gpio_xor_latch[w] = 0u; }
                    g_gpio_latch_init = 1u;
                } else {
                    for (int w = 0; w < 5; w++) {
                        g_gpio_xor_latch[w] |= (cur_psr[w] ^ g_gpio_prev[w]);
                        g_gpio_prev[w] = cur_psr[w];
                    }
                }
            }
            dsp_state_t *st = dsp_state();

            if (autosave_tick(st->in_peak, st->out_peak)) autosave_write();
            if (g_usb_reattach) usb_reattach_tick(tick_count);

            const usb_stats_t *us = usb_dev_stats();
            proto_session_watch(&g_proto, us->configured, us->bus_resets + us->suspends);
            if (us->configured && g_backup_led_mode == 0u) {
                if (g_proto.role == PROTO_ROLE_EDITOR) {
                    /* Meter/tuner SysEx only while the OpenRig app is present (PING within ~4 s).
                     * Otherwise a USB-MIDI host (e.g. CME H4MIDI) sees continuous TX with no listener
                     * and may load the shared bus — GitHub issue #8. */
                    if ((tick_count & 3u) == 0u && usb_midi_tx_idle() && autosave_host_present()) {
                        if (tuner_state()->active) {
                            send_tuner_sysex();  /* 25 fps live Chromatic Tuner pitch telemetry while tuning */
                        } else {
                            send_meters_sysex(); /* 25 fps live Guitar In + ToneX Out meters (yields if busy)! */
                        }
                    }
                } else if (cold_code_ready()) {
                    proto_tick(tick_count); /* any other host: block reports, the streams it asked for */
                }
            }
            /* Steady DC progress / done LED override during QSPI backup or install */
            if (g_backup_led_mode != 0u) {
                if (g_backup_led_ticks > 0u) {
                    g_backup_led_ticks--;
                    if (g_backup_led_ticks == 0u) g_backup_led_mode = 0u;
                }
                if (g_backup_led_mode != 0u) {
                    backup_led_render();
                }
            }
            /* LED override from SysEx LED_SET command */
            if (g_backup_led_mode != 0u) {
                /* rainbow backup progress active */
            } else if (g_led_override_active) {
                if (g_led_override_ticks > 0u) {
                    g_led_override_ticks--;
                    if (g_led_override_ticks == 0u) g_led_override_active = 0;
                }
                if (g_led_override_active) {
                    for (int l = 0; l < 4; l++) board_led_color_idx(l, g_led_override_color);
                }
            }

            pedal_ui_tick(&cur_ctrl, tick_count, (g_backup_led_mode != 0u || g_led_override_active) ? 1 : 0);
        }
    }
}
