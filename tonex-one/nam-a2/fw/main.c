#include <stdint.h>
#include <stddef.h>
#include "../deps/imxrt.h"
#include "board.h"
#include "bt_cybt.h"
#include "chip_uid.h"
#include "tempmon.h"
#include "sdram.h"
#include "cold.h"
#include "codec.h"
#include "usb_dev.h"
#include "usb_role.h"
#include "usb_uac2.h"
#include "ext_cfg.h"
#include "fs_opts.h"
#define MIDI_MAP_V2_IMPL 1
#include "midi_map.h"
#include "param_sysex.h"
#include "controller_proto.h"
#include "fw_version.h"
#include "dsp.h"
#include "tuner.h"
#include "preset_store.h"
#include "qspi_ro.h"
#include "flash_bk.h"
#include "autosave.h"
#include "looper.h"
#include "freeze.h"
#include "pedal_ui.h"
#include "ik125_panel.h"
#include "tempo.h"
#include "midi_clock.h"
#include "ptype.h"
#include "dyneq_store.h"
#include "eq_store.h"
#include "spectrum.h"
#include "hw_report.h"
#include "out_route.h"
#include "flash_owner.h"
#include "gpio_probe_validate.h"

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
enum { UL_KIND_NONE = 0, UL_KIND_NAM = 1, UL_KIND_IR_SHORT = 2, UL_KIND_IR_LONG = 3 };
static uint8_t  g_ul_owner = 0u;
static uint8_t  g_ul_kind = UL_KIND_NONE;
static uint8_t  g_ul_corrupt = 0u;
static uint32_t g_ul_last_tick = 0u;
#ifdef TONEX_ONE_PLUS
static uint32_t g_ul_bt_err_gen = 0u;
#endif
/* 200 ms Acoustic IR upload staging state (buffer lazily allocated in SDRAM; 0 B DTCM/OCRAM). */
COLD_TEXT static uint8_t ul_cur_src_cold(void);
COLD_TEXT static int ul_owner_alive_cold(uint8_t owner, uint32_t last_tick, uint32_t bt_gen);
static uint8_t *g_ul_ac_buf;
static char     g_ul_ac_name[24];
static uint32_t g_ul_ac_written   = 0u;
static uint32_t g_ul_ac_last_tick = 0u;
static uint8_t  g_ul_ac_slot      = 0u;
static uint8_t  g_ul_ac_owner     = 0u;
static uint8_t  g_ul_ac_corrupt   = 0u;
#ifdef TONEX_ONE_PLUS
static uint32_t g_ul_ac_bt_gen    = 0u;
#endif

/* Single shared audio block buffer for fw_main() and flash_hold_pump_once()
 * (never concurrent; saves 1,536 B of stack across the main loop + flash-hold save path). */
static float g_audio_hw_l[DSP_MAX_BLOCK_SIZE]  __attribute__((section(".dtcm")));
static float g_audio_hw_r[DSP_MAX_BLOCK_SIZE]  __attribute__((section(".dtcm")));
static float g_audio_dac_l[DSP_MAX_BLOCK_SIZE] __attribute__((section(".dtcm")));
static float g_audio_dac_r[DSP_MAX_BLOCK_SIZE] __attribute__((section(".dtcm")));

/* Verified QSPI flash writer staging buffer (in .usbdma to preserve DTCM stack headroom) */
static uint8_t  g_fw_sec_buf[4096] __attribute__((section(".usbdma"), aligned(4)));
static flash_owner_state_t g_flash_owner;
static uint8_t  g_fw_unlocked = 0u;
static uint32_t g_fw_start = 0u;
static uint32_t g_fw_total = 0u;
static uint32_t g_fw_done_bytes = 0u;

#ifndef TONEX_ONE_PLUS
/* Saved FlexSPI1A SD_B1_10/11 mux/pad state to coexist cleanly with AK4619VN bit-banged I2C */
static uint32_t g_qspi_mux10 = 0u, g_qspi_pad10 = 0u;
static uint32_t g_qspi_mux11 = 0u, g_qspi_pad11 = 0u;
static uint8_t  g_qspi_pins_saved = 0u;
#endif

/* The MIDI map (midi_map.h): the only way a controller reaches the pedal's functions (v1.3.46).
 * v1.4.44 (#178): 256-entry scoped table (Global + Per-Preset) lives in SDRAM (~2.8 KB, freeing
 * 640 B of DTCM) and persists in dedicated 4 KB QSPI sector PRESET_V2_MIDIMAP_OFF ("OMM2"). */
#define MM_FB_SEND    0x01u /* send LED feedback for this mapping */
#define MM_FB_LEARNED 0x02u /* made on the pedal (ALT + controller button) */
typedef struct {
    uint8_t flags, on, off;
} midi_fb_t;

#define PERSIST_MM2_MAGIC 0x324D4D4Fu /* "OMM2" */
typedef struct {
    uint32_t         magic;
    uint16_t         count;
    uint16_t         reserved;
    midi_map_entry_t map[MIDI_MAP_V2_MAX];
    midi_fb_t        fb[MIDI_MAP_V2_MAX];
    uint8_t          scope[MIDI_MAP_V2_MAX];
    uint32_t         crc32;
} openrig_persist_mm2_t;
_Static_assert(sizeof(openrig_persist_mm2_t) <= 4096u, "openrig_persist_mm2_t fits 4 KB flash sector");

typedef struct {
    midi_map_entry_t      map[MIDI_MAP_V2_MAX];
    midi_fb_t             fb[MIDI_MAP_V2_MAX];
    uint8_t               scope[MIDI_MAP_V2_MAX];
    uint8_t               fb_sent[MIDI_MAP_V2_MAX];
#ifdef TONEX_ONE_PLUS_BLE_CENTRAL
    uint8_t               fb_sent_ble[MIDI_MAP_V2_MAX];
#endif
    openrig_persist_mm2_t persist_buf;
    openrig_persist_mm2_t persist_rd;
} midi_map_ram_t;

static midi_map_ram_t *g_mm = 0;
static uint16_t        g_midi_map_count = 0u;
#ifndef TONEX_PEDAL_IK129
static uint8_t         g_fb_last_slot = 0xFFu;
#endif
#ifdef TONEX_ONE_PLUS_BLE_CENTRAL
static uint8_t         g_fb_last_slot_ble = 0xFFu;
#endif
static void controller_feedback_invalidate(void);

COLD_TEXT static midi_map_ram_t *midi_map_ram_ensure(void) {
    if (!g_mm && sdram_ok()) {
        g_mm = (midi_map_ram_t *)sdram_alloc(sizeof(midi_map_ram_t));
        if (g_mm) {
            memset(g_mm, 0, sizeof(*g_mm));
            memset(g_mm->scope, MM_SCOPE_GLOBAL, sizeof(g_mm->scope));
            memset(g_mm->fb_sent, 0xFF, sizeof(g_mm->fb_sent));
#ifdef TONEX_ONE_PLUS_BLE_CENTRAL
            memset(g_mm->fb_sent_ble, 0xFF, sizeof(g_mm->fb_sent_ble));
#endif
        }
    }
    return g_mm;
}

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
static uint32_t g_audio_blocks;
#if DSP_HAS_SMALL_BLOCK
static uint32_t g_bg_last_blk;
#endif

static inline uint8_t f_to_cc(float v) {
    if (v <= 0.0f) return 0u;
    if (v >= 1.0f) return 127u;
    return (uint8_t)(v * 127.0f + 0.5f);
}

static inline float cc_to_f(uint8_t v) {
    return (float)(v & 0x7Fu) * (1.0f / 127.0f);
}

/* Per-transport protocol session (controller_proto.h): role (none / controller / editor),
 * subscribed streams, and block shadow. USB and BLE maintain independent sessions on TONEX ONE+
 * so concurrent links cannot demote or promote each other. */
#ifdef TONEX_ONE_PLUS
static proto_session_t g_proto_usb;
static proto_session_t g_proto_ble;
static proto_session_t *g_proto_cur = &g_proto_usb;
#define g_proto (*g_proto_cur)
static uint8_t  g_sysex_rx_src = USB_MIDI_DST_USB;
static uint8_t  g_in_sysex_dispatch = 0u;

#define PROTO_EACH_TARGET(body) do { \
    if (g_in_sysex_dispatch) { \
        body \
    } else if (cold_code_ready()) { \
        g_in_sysex_dispatch = 1u; \
        if (usb_dev_stats()->configured) { \
            g_proto_cur = &g_proto_usb; \
            usb_midi_set_tx_dst(USB_MIDI_DST_USB); \
            body \
        } \
        if (bt_cybt_connected()) { \
            g_proto_cur = &g_proto_ble; \
            usb_midi_set_tx_dst(USB_MIDI_DST_BLE); \
            body \
        } \
        g_in_sysex_dispatch = 0u; \
        g_proto_cur = &g_proto_usb; \
        usb_midi_set_tx_dst(USB_MIDI_DST_ALL); \
    } \
} while (0)

#define METERS_SYSEX_LEN (8u + 3u * FX_ASSIGNABLE_SLOTS + 3u + FX_NUM_BLOCKS + 1u + DYNEQ_BANDS + (FX_ASSIGNABLE_SLOTS * DYNEQ_BANDS) + 2u * FX_ASSIGNABLE_SLOTS + 1u)

COLD_TEXT static void send_tuner_sysex(void);
COLD_TEXT static uint32_t build_meters_sysex(uint8_t *msg);
COLD_TEXT static void proto_tick_ex(uint32_t now, uint8_t *want_meters);

COLD_TEXT static void proto_watch_and_tick_cold(uint32_t tick_count, int allow_streams) {
    const usb_stats_t *us = usb_dev_stats();
    uint32_t ble_up = bt_cybt_connected() ? 1u : 0u;
    proto_session_watch(&g_proto_usb, us->configured, us->bus_resets + us->suspends);
    proto_session_watch(&g_proto_ble, ble_up, bt_cybt_disconnect_gen());
    if (!allow_streams) return;
    proto_session_t *sessions[2] = { &g_proto_usb, &g_proto_ble };
    uint8_t dsts[2] = { USB_MIDI_DST_USB, USB_MIDI_DST_BLE };
    uint32_t ups[2] = { us->configured, ble_up };
    uint8_t meter_mask = 0u;
    g_in_sysex_dispatch = 1u;
    for (int ti = 0; ti < 2; ti++) {
        if (!ups[ti]) continue;
        g_proto_cur = sessions[ti];
        usb_midi_set_tx_dst(dsts[ti]);
        if (g_proto.role == PROTO_ROLE_EDITOR) {
            if (usb_midi_tx_idle() && (uint32_t)(tick_count - g_proto.last_rx) < 400u) {
                if (tuner_state()->active) {
                    if ((tick_count & 3u) == 0u) send_tuner_sysex();
                    else if ((tick_count & 3u) == 2u) meter_mask |= dsts[ti];
                } else if ((tick_count & 3u) == 0u) {
                    meter_mask |= dsts[ti];
                }
            }
        } else {
            uint8_t want_m = 0u;
            proto_tick_ex(tick_count, &want_m);
            if (want_m) meter_mask |= dsts[ti];
        }
    }
    if (meter_mask != 0u) {
        uint8_t msg[METERS_SYSEX_LEN];
        uint32_t n = build_meters_sysex(msg);
        for (int ti = 0; ti < 2; ti++) {
            if (meter_mask & dsts[ti]) {
                g_proto_cur = sessions[ti];
                usb_midi_set_tx_dst(dsts[ti]);
                usb_midi_send_sysex(msg, (int)n);
            }
        }
    }
    g_in_sysex_dispatch = 0u;
    g_proto_cur = &g_proto_usb;
    usb_midi_set_tx_dst(USB_MIDI_DST_ALL);
}
#else
#define METERS_SYSEX_LEN (8u + 3u * FX_ASSIGNABLE_SLOTS + 3u + FX_NUM_BLOCKS + 1u + DYNEQ_BANDS + (FX_ASSIGNABLE_SLOTS * DYNEQ_BANDS) + 2u * FX_ASSIGNABLE_SLOTS + 1u)
static proto_session_t g_proto;
#define PROTO_EACH_TARGET(body) do { body } while (0)
#endif

/* A change made on the pedal, for the USB host (param_sysex.h). Before v1.3.46: CC <param> on
 * channel 1. Parameters can move block settings too (Gain, Bass..), so block reports follow. */
static void send_param_report(uint8_t param, uint8_t val) {
    uint8_t msg[PARAM_REPORT_LEN];
    param_report_sysex(msg, param, val);
    usb_midi_send_sysex(msg, sizeof(msg));
#ifdef TONEX_ONE_PLUS
    g_proto_usb.blocks_dirty = 1u;
    g_proto_ble.blocks_dirty = 1u;
#else
    g_proto.blocks_dirty = 1u;
#endif
}

static int g_ext_slot_override = -1;
static midi_bank_state_t g_midi_bank;

COLD_TEXT static int resolve_slot_arg(uint8_t raw_byte, int allow_live, int has_silent_bit) {
    if (g_ext_slot_override >= 0) {
        return (g_ext_slot_override < DSP_NUM_SLOTS) ? g_ext_slot_override : -1;
    }
    if (allow_live && (raw_byte & 0x7Fu) == 0x7Fu) return -1;
    if (has_silent_bit) return (int)(raw_byte & 0x3Fu);
    return (int)(raw_byte & 0x7Fu);
}

static inline void sysex_append_slot_hi(uint8_t *buf, int *n, int slot) {
    if (slot >= 127 && slot < DSP_NUM_SLOTS) buf[(*n)++] = (uint8_t)((slot >> 7) & 0x7Fu);
}

/* The preset selected on the pedal, for the USB host. Before v1.3.46: Program Change <slot>. */
COLD_TEXT static void send_slot_report(uint8_t slot) {
    uint8_t msg[SLOT_REPORT_MAX_LEN];
    int len = slot_report_sysex_ext(msg, (uint16_t)slot);
    usb_midi_send_sysex(msg, (uint32_t)len);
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

/* Fast IEEE-754 log2 -> 0..127 wide-range dB meter (0 = silent <= -95.25 dBFS, 1..127 = -94.5..0.0 dBFS, 0.75 dB/step) */
COLD_TEXT static uint8_t peak_to_db7_wide(float pk) {
    if (!(pk > 1.728e-5f)) return 0u;
    if (pk >= 1.0f) return 127u;
    union { float f; uint32_t u; } v = { pk };
    int exp = (int)((v.u >> 23) & 0xFFu) - 127;
    float frac = (float)(v.u & 0x7FFFFFu) * (1.0f / 8388608.0f);
    float db = ((float)exp + frac) * 6.0206f;
    int s = (int)((db + 95.25f) * (4.0f / 3.0f) + 0.5f);
    if (s < 0) s = 0;
    if (s > 127) s = 127;
    return (uint8_t)s;
}

/* 0x42: F0 7D 4E 32 42 <in> <out> [v1.3.8+, per assignable slot in fx_slot_index order:
 *       <comp gain x 10: 64 + 2 dB> <comp in x 10> <comp out x 10>] [v1.3.36+: <loop pk x 3>]
 *       [v1.3.59+: <block out pk x 14, FX_* index order>] [v1.3.60+: <out lim GR: 0.5 dB/step>]
 *       [v1.3.61+: <dyneq band gain x 4: 64 + 2 dB>, the first enabled Dynamic EQ block]
 *       [v1.3.73+: <dyneq band gain x 4 x 10, per assignable slot in fx_slot_index order>]
 *       [v1.4.29+: <comp in wide x 10> <comp out wide x 10>, 0 = silent, 1..127 = -94.5..0 dBFS at 0.75 dB/step]
 *       [v1.4.4+: <env_trig_cc> at len-2] F7 */
COLD_TEXT static uint32_t build_meters_sysex(uint8_t *msg) {
    float pk_in = 0.0f, pk_out = 0.0f;
    float c_in[FX_ASSIGNABLE_SLOTS], c_out[FX_ASSIGNABLE_SLOTS];
    float lp[3];
    float bp[FX_NUM_BLOCKS];
    uint8_t dq[DYNEQ_BANDS];
    uint8_t dqb[FX_ASSIGNABLE_SLOTS * DYNEQ_BANDS];
    dsp_take_peaks(&pk_in, &pk_out);
    looper_take_peaks(lp);
    dsp_take_block_peaks(bp);
    float lim_min_g = dsp_take_out_lim_min_g();
    dsp_take_dyneq_meters(dq);
    dsp_take_dyneq_block_meters(dqb);
    msg[0] = 0xF0u;
    msg[1] = 0x7Du;
    msg[2] = 0x4Eu;
    msg[3] = 0x32u;
    msg[4] = 0x42u;
    msg[5] = peak_to_db7(pk_in);
    msg[6] = peak_to_db7(pk_out);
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
    for (unsigned i = 0; i < DYNEQ_BANDS; i++) {
        msg[7u + 3u * FX_ASSIGNABLE_SLOTS + 3u + FX_NUM_BLOCKS + 1u + i] = dq[i] & 0x7Fu;
    }
    for (unsigned i = 0; i < sizeof(dqb); i++) {
        msg[7u + 3u * FX_ASSIGNABLE_SLOTS + 3u + FX_NUM_BLOCKS + 1u + DYNEQ_BANDS + i] = dqb[i] & 0x7Fu;
    }
    unsigned comp_wide_off = 7u + 3u * FX_ASSIGNABLE_SLOTS + 3u + FX_NUM_BLOCKS + 1u + DYNEQ_BANDS + (unsigned)sizeof(dqb);
    for (unsigned i = 0; i < FX_ASSIGNABLE_SLOTS; i++) {
        msg[comp_wide_off + i]                       = peak_to_db7_wide(c_in[i]);
        msg[comp_wide_off + FX_ASSIGNABLE_SLOTS + i] = peak_to_db7_wide(c_out[i]);
    }
    if (tuner_state()->active && dsp_state()->tuner_mute) {
        /* Keep Guitar In live while muted tuning; quiet downstream out/block peaks and keep 64-centered dB gains neutral. */
        msg[6] = 0u;
        for (unsigned i = 0u; i < FX_ASSIGNABLE_SLOTS; i++) {
            msg[7u + i] = 64u;
            msg[7u + FX_ASSIGNABLE_SLOTS + i] = 0u;
            msg[7u + 2u * FX_ASSIGNABLE_SLOTS + i] = 0u;
        }
        unsigned tail_off = 7u + 3u * FX_ASSIGNABLE_SLOTS;
        for (unsigned i = 0u; i < 3u + FX_NUM_BLOCKS + 1u; i++) {
            msg[tail_off + i] = 0u;
        }
        unsigned dyneq_off = tail_off + 3u + FX_NUM_BLOCKS + 1u;
        for (unsigned i = 0u; i < DYNEQ_BANDS + sizeof(dqb); i++) {
            msg[dyneq_off + i] = 64u;
        }
        for (unsigned i = 0u; i < 2u * FX_ASSIGNABLE_SLOTS; i++) {
            msg[comp_wide_off + i] = 0u;
        }
    }
    msg[METERS_SYSEX_LEN - 2u] = (tuner_state()->active && dsp_state()->tuner_mute)
                               ? 0u : (cold_code_ready() ? (env_trig_take_meter_cc() & 0x7Fu) : 0u);
    msg[METERS_SYSEX_LEN - 1u] = 0xF7u;
    return METERS_SYSEX_LEN;
}

#ifndef TONEX_ONE_PLUS
COLD_TEXT static void send_meters_sysex(void) {
    uint8_t msg[METERS_SYSEX_LEN];
    uint32_t n = build_meters_sysex(msg);
    usb_midi_send_sysex(msg, (int)n);
}
#endif

/* 0x49 TUNER: to the editor, or to a host that subscribed to the tuner (controller_proto.h). */
COLD_TEXT static void send_tuner_sysex(void) {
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
    PROTO_EACH_TARGET({
        if (proto_stream_on(&g_proto, PROTO_STREAM_TUNER)) {
            usb_midi_send_sysex(msg, sizeof(msg));
        }
    });
}

/* 1 when this firmware was started from flash (it is the installed one), 0 when loaded into RAM. */
static uint8_t g_booted_from_flash = 0u;

COLD_TEXT static void send_ping_reply(void) {
    dsp_state_t *st = dsp_state();
    uint16_t mask = dsp_valid_slot_mask();
    uint8_t cpu_pct = (uint8_t)((st->cpu_pct_x10 + 5u) / 10u);
    if (cpu_pct > 127u) cpu_pct = 127u;
    uint8_t msg[45] = {
        0xF0, 0x7D, 0x4E, 0x32, 0x41,
        FW_VERSION_MAJOR & 0x7Fu, FW_VERSION_MINOR & 0x7Fu, /* firmware v1.x (unified with OpenRig version; patch in byte 21) */
        16u,                                   /* legacy 7-bit clean slot count; real 150 advertised via HELLO PROTO_FEAT_SLOTS_150 */
        st->active_slot & 0x7Fu,
        cpu_pct,
        (uint8_t)(mask & 0x7Fu),
        (uint8_t)((mask >> 7) & 0x7Fu),
        (uint8_t)((mask >> 14) & 0x03u),
        f_to_cc(st->gain) & 0x7Fu,
        f_to_cc(st->bass) & 0x7Fu,
        f_to_cc(st->mid) & 0x7Fu,
        f_to_cc(st->treble) & 0x7Fu,
        f_to_cc(st->volume) & 0x7Fu,
        st->bypass & 1u,
        route_legacy_cold() & 0x7Fu,           /* v1.3.51: older apps read 0/1 */
        st->color_idx & 7u,
        FW_VERSION_PATCH & 0x7Fu,              /* patch (fw_version.h) */
        g_booted_from_flash & 1u,              /* v1.2.13+: 1 = started from flash (installed), 0 = RAM */
        board_info()->id & 0x7Fu,              /* exp/tonex-pedal: BOARD_ID_* (board.h); absent = ToneX One */
        FW_BOARD_BUILD & 0x7Fu,                /* exp/tonex-pedal: the board's own test build (fw_version.h) */
        codec_board_variant() & 0x7Fu,         /* exp/tonex-pedal: board version (codec.h), 0 = only one */
        /* 26..41: chip unique ID (chip_uid.h), one hex digit's value (0..15) per byte, as in the USB serial */
        0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
        tempmon_temp_c() & 0x7Fu,              /* 42: die temperature in C, 127 if unavailable */
        (uint8_t)((st->active_slot >> 7) & 0x7Fu), /* 43: active_slot high 7 bits (0..1 for 0..149) */
        0xF7
    };
    char uid[CHIP_UID_HEX_LEN + 1u];
    chip_uid_hex(uid);
    for (unsigned i = 0u; i < CHIP_UID_HEX_LEN; i++) {
        char c = uid[i];
        msg[26u + i] = (uint8_t)(c <= '9' ? c - '0' : c - 'A' + 10);
    }
    usb_midi_send_sysex(msg, sizeof(msg));
}

/* 0x62: F0 7D 4E 32 62 <on> <auto-saved mask lo7 mid7 hi2> <writable: 1 = installed firmware> F7 */
COLD_TEXT static void send_mtap_state(uint8_t target);

/* MTAP_SET payload -> live preset or slot, then MTAP_STATE back. */
COLD_TEXT static void mtap_sysex_set(const uint8_t *p) {
    int slot_arg = resolve_slot_arg(p[0], 1, 0);
    mtap_unit_t u;
    u.block = p[2] & 0x7Fu;
    u.flags = p[3] & 0x7Fu;
    for (uint32_t t = 0; t < MTAP_TAPS; t++) {
        const uint8_t *q = &p[4u + t * 5u];
        u.tap[t].time_hi = q[0] & 0x7Fu; u.tap[t].time_lo = q[1] & 0x7Fu;
        u.tap[t].fb_cc = q[2] & 0x7Fu; u.tap[t].pan_cc = q[3] & 0x7Fu; u.tap[t].lvl_cc = q[4] & 0x7Fu;
    }
    dsp_set_mtap(slot_arg, p[1] & 1u, &u);
    send_mtap_state((slot_arg >= 0) ? (uint8_t)(slot_arg & 0x7Fu) : 0x7Fu);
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

/* MTAP_STATE 0x64: <slot|0x7F> then mtap_to_wire [optional trailing slot_hi7 if slot >= 128] */
COLD_TEXT static void send_mtap_state(uint8_t target) {
    int slot_arg = resolve_slot_arg(target, 1, 0);
    mtap_cfg_t c;
    dsp_get_mtap(slot_arg, &c);
    uint8_t r[8u + 1u + FX_TIME_INSTANCES * MTAP_UNIT_WIRE];
    int n = 0;
    r[n++] = 0xF0; r[n++] = 0x7D; r[n++] = 0x4E; r[n++] = 0x32; r[n++] = 0x64;
    r[n++] = (slot_arg >= 0) ? (uint8_t)(slot_arg & 0x7Fu) : 0x7Fu;
    n += mtap_to_wire(&c, &r[n]);
    sysex_append_slot_hi(r, &n, slot_arg);
    r[n++] = 0xF7;
    usb_midi_send_sysex(r, (uint32_t)n);
}

/* DYNEQ_STATE 0x4C (v1.3.61, #33): <slot|0x7F> <32 B bands> [blk|0x7F] [slot_hi7 if stored slot >= 127]. */
COLD_TEXT static void send_dyneq_state(uint8_t target, uint8_t blk) {
    int slot_arg = resolve_slot_arg(target, 1, 0);
    dyneq_cfg_t c;
    dsp_get_dyneq(slot_arg, (blk < FX_NUM_BLOCKS) ? (int)blk : -1, &c);
    uint8_t r[10u + DYNEQ_WIRE_LEN];
    int n = 0;
    r[n++] = 0xF0; r[n++] = 0x7D; r[n++] = 0x4E; r[n++] = 0x32; r[n++] = 0x4Cu;
    r[n++] = (slot_arg >= 0) ? (uint8_t)(slot_arg & 0x7Fu) : 0x7Fu;
    dyneq_to_wire(&c, &r[n]);
    n += (int)DYNEQ_WIRE_LEN;
    if (blk < FX_NUM_BLOCKS) {
        r[n++] = blk;
    } else if (slot_arg >= 127) {
        r[n++] = 0x7Fu; /* unambiguous sentinel so stored slot >= 127 is always 41 bytes */
    }
    sysex_append_slot_hi(r, &n, slot_arg);
    r[n++] = 0xF7;
    usb_midi_send_sysex(r, (uint32_t)n);
}

/* DYNEQ_SET 0x57: <slot|0x7F> <32 B bands> [v1.3.73+: <block>] */
COLD_TEXT static void dyneq_sysex_set(const uint8_t *p, int plen) {
    int slot_arg = resolve_slot_arg(p[0], 1, 0);
    uint8_t blk = (plen >= 34) ? (uint8_t)(p[33] & 0x7Fu) : 0x7Fu;
    dyneq_cfg_t c;
    dyneq_from_wire(&c, &p[1]);
    dsp_set_dyneq(slot_arg, (blk < FX_NUM_BLOCKS) ? (int)blk : -1, &c);
    send_dyneq_state((slot_arg >= 0) ? (uint8_t)(slot_arg & 0x7Fu) : 0x7Fu, blk);
}

/* Wire helpers for per-block NAM metadata calibration (v1.3.62): 9 bytes (flags + 4 x 2x7b). */
COLD_TEXT static int nam_cal_to_wire(const nam_cal_cfg_t *c, uint8_t out[NAM_CAL_WIRE_LEN]) {
    out[0] = c->flags & 0x3Fu;
    int16_t vals[4] = { c->in_db10[0], c->out_db10[0], c->in_db10[1], c->out_db10[1] };
    for (int i = 0; i < 4; i++) {
        int32_t v = (int32_t)vals[i];
        if (v < -NAM_CAL_DB10_MAX) v = -NAM_CAL_DB10_MAX;
        if (v >  NAM_CAL_DB10_MAX) v =  NAM_CAL_DB10_MAX;
        uint32_t u = (uint32_t)(v + NAM_CAL_DB10_MAX);
        out[1 + i * 2]     = (uint8_t)((u >> 7) & 0x7Fu);
        out[1 + i * 2 + 1] = (uint8_t)(u & 0x7Fu);
    }
    return (int)NAM_CAL_WIRE_LEN;
}

COLD_TEXT static void send_nam_cal_state(uint8_t target) {
    int slot_arg = resolve_slot_arg(target, 1, 0);
    nam_cal_cfg_t c;
    dsp_get_nam_cal(slot_arg, &c);
    uint8_t r[8u + NAM_CAL_WIRE_LEN];
    int n = 0;
    r[n++] = 0xF0; r[n++] = 0x7D; r[n++] = 0x4E; r[n++] = 0x32; r[n++] = 0x4Du;
    r[n++] = (slot_arg >= 0) ? (uint8_t)(slot_arg & 0x7Fu) : 0x7Fu;
    n += nam_cal_to_wire(&c, &r[n]);
    sysex_append_slot_hi(r, &n, slot_arg);
    r[n++] = 0xF7;
    usb_midi_send_sysex(r, (uint32_t)n);
}

COLD_TEXT static void nam_cal_sysex_set(const uint8_t *p) {
    int slot_arg = resolve_slot_arg(p[0], 1, 0);
    nam_cal_cfg_t c;
    c.magic = NAM_CAL_MAGIC;
    c.flags = p[1] & 0x3Fu;
    int16_t vals[4];
    for (int i = 0; i < 4; i++) {
        uint32_t u = (((uint32_t)(p[2 + i * 2] & 0x7Fu)) << 7) | (uint32_t)(p[2 + i * 2 + 1] & 0x7Fu);
        int32_t v = (int32_t)u - NAM_CAL_DB10_MAX;
        if (v < -NAM_CAL_DB10_MAX) v = -NAM_CAL_DB10_MAX;
        if (v >  NAM_CAL_DB10_MAX) v =  NAM_CAL_DB10_MAX;
        vals[i] = (int16_t)v;
    }
    c.in_db10[0]  = vals[0];
    c.out_db10[0] = vals[1];
    c.in_db10[1]  = vals[2];
    c.out_db10[1] = vals[3];
    dsp_set_nam_cal(slot_arg, &c);
    send_nam_cal_state((slot_arg >= 0) ? (uint8_t)(slot_arg & 0x7Fu) : 0x7Fu);
}

/* Wire helpers for per-slot extra EQ HP/LP cuts (v1.3.62): 12 bytes = 3 x { blk|0x7F, lo, hi, slopes }. */
COLD_RODATA static const uint8_t k_sidx_to_blk[FX_ASSIGNABLE_SLOTS] = {
    FX_GATE, FX_COMP, FX_DRIVE, FX_EQ, FX_MOD, FX_DELAY, FX_REVERB, FX_PITCH, FX_FILTER, FX_MOD2
};

COLD_TEXT static int eq_cut_ext_to_wire(const eq_cut_ext_t *ext, uint8_t out[EQ_CUT_EXT_WIRE_LEN]) {
    for (unsigned i = 0; i < EQ_CUT_EXT_MAX; i++) {
        uint8_t sidx = ext->e[i].sidx_slopes & 0x0Fu;
        if (sidx < FX_ASSIGNABLE_SLOTS) {
            out[i * 4u + 0u] = k_sidx_to_blk[sidx];
            out[i * 4u + 1u] = ext->e[i].lo_cc & 0x7Fu;
            out[i * 4u + 2u] = ext->e[i].hi_cc & 0x7Fu;
            out[i * 4u + 3u] = (ext->e[i].sidx_slopes >> 4) & 0x0Fu;
        } else {
            out[i * 4u + 0u] = 0x7Fu;
            out[i * 4u + 1u] = EQ_CUT_LO_OFF;
            out[i * 4u + 2u] = EQ_CUT_HI_OFF;
            out[i * 4u + 3u] = 0u;
        }
    }
    return (int)EQ_CUT_EXT_WIRE_LEN;
}

COLD_TEXT static void send_eq_cut_blk_state(uint8_t target) {
    int slot_arg = resolve_slot_arg(target, 1, 0);
    eq_cut_ext_t ext;
    dsp_get_eq_cut_ext(slot_arg, &ext);
    uint8_t r[8u + EQ_CUT_EXT_WIRE_LEN];
    int n = 0;
    r[n++] = 0xF0; r[n++] = 0x7D; r[n++] = 0x4E; r[n++] = 0x32; r[n++] = 0x4Eu;
    r[n++] = (slot_arg >= 0) ? (uint8_t)(slot_arg & 0x7Fu) : 0x7Fu;
    n += eq_cut_ext_to_wire(&ext, &r[n]);
    sysex_append_slot_hi(r, &n, slot_arg);
    r[n++] = 0xF7;
    usb_midi_send_sysex(r, (uint32_t)n);
}

COLD_TEXT static void eq_cut_blk_sysex_set(const uint8_t *p) {
    int slot_arg   = resolve_slot_arg(p[0], 1, 0);
    uint8_t blk    = p[1] & 0x0Fu;
    uint8_t lo_cc  = p[2] & 0x7Fu;
    uint8_t hi_cc  = p[3] & 0x7Fu;
    uint8_t slopes = p[4] & 0x0Fu;
    dsp_set_eq_cut_block(slot_arg, blk, lo_cc, hi_cc, slopes);
    send_eq_cut_blk_state((slot_arg >= 0) ? (uint8_t)(slot_arg & 0x7Fu) : 0x7Fu);
}

COLD_TEXT static void send_autosave_state(void) {
    uint16_t m = autosave_saved_mask();
    uint8_t msg[11] = { 0xF0, 0x7D, 0x4E, 0x32, 0x62, (uint8_t)(autosave_enabled() ? 1u : 0u),
                        (uint8_t)(m & 0x7Fu), (uint8_t)((m >> 7) & 0x7Fu), (uint8_t)((m >> 14) & 0x03u),
                        g_booted_from_flash, 0xF7 };
    usb_midi_send_sysex(msg, sizeof(msg));
}

static uint16_t autosave_page_mask(uint8_t page) {
    uint32_t bits[5];
    autosave_saved_bits(bits);
    unsigned start = (unsigned)page * 16u;
    if (start >= (unsigned)DSP_NUM_SLOTS) return 0u;
    unsigned w = start >> 5;
    unsigned sh = start & 31u;
    return (uint16_t)((bits[w] >> sh) & 0xFFFFu);
}

static void autosave_clear_page_mask(uint8_t page, uint16_t m) {
    unsigned start = (unsigned)page * 16u;
    if (start >= (unsigned)DSP_NUM_SLOTS) return;
    uint32_t clr[5] = { 0u, 0u, 0u, 0u, 0u };
    unsigned w = start >> 5;
    unsigned sh = start & 31u;
    clr[w] = ((uint32_t)m) << sh;
    autosave_clear_saved_bits(clr);
}

COLD_TEXT static void send_autosave_state_page(uint8_t page) {
    if (page >= 10u) page = 9u;
    uint16_t m = autosave_page_mask(page);
    uint8_t msg[12] = { 0xF0, 0x7D, 0x4E, 0x32, 0x62, (uint8_t)(autosave_enabled() ? 1u : 0u),
                        (uint8_t)(m & 0x7Fu), (uint8_t)((m >> 7) & 0x7Fu), (uint8_t)((m >> 14) & 0x03u),
                        g_booted_from_flash, page, 0xF7 };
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
    PROTO_EACH_TARGET({
        if (g_proto.role != PROTO_ROLE_EDITOR) {
            g_proto.blocks_dirty = 1u;
        } else if (cold_code_ready()) {
            send_fx_state(dsp_state(), 0x73u, 0);
        }
    });
}

/* TYPE_MEM (0x1B, v1.3.55): the per-type memory of a slot or of the live preset (`wire` 0x7F), in
 * parts: <slot|0x7F> <part> <more> then records <block> <key> <len> <payload> [slot_hi7 if more & 0x02]. */
COLD_TEXT static void send_type_mem(uint8_t wire) {
    int slot_arg = resolve_slot_arg(wire, 1, 0);
    uint8_t tag = (slot_arg < 0) ? (uint8_t)PT_SLOT_LIVE : (uint8_t)slot_arg;
    int total = pt_count(tag), cursor = 0;
    uint8_t part = 0u;
    do {
        uint8_t r[256];
        int max_pl = (int)(sizeof(r) - 10u); /* 5 hdr + slot + part + more + optional slot_hi7 + F7 */
        int n = 0;
        r[n++] = 0xF0; r[n++] = 0x7D; r[n++] = 0x4E; r[n++] = 0x32; r[n++] = 0x1B;
        r[n++] = (slot_arg >= 0) ? (uint8_t)(slot_arg & 0x7Fu) : 0x7Fu;
        r[n++] = part & 0x7Fu;
        int more_at = n++;
        int before = cursor;
        n += pt_wire_get(tag, &cursor, r + n, max_pl);
        uint8_t more = (cursor < total && cursor > before) ? 1u : 0u;
        if (slot_arg >= 127) more |= 0x02u; /* distinguishes stored slot 127 from live 0x7F */
        r[more_at] = more;
        if (more & 0x02u) r[n++] = (uint8_t)((slot_arg >> 7) & 0x7Fu);
        r[n++] = 0xF7;
        usb_midi_send_sysex(r, (uint32_t)n);
        if (cursor == before) break;
        part++;
    } while (cursor < total && part < 0x7Fu);
}

/* A block switched type (pedal MIDI map, or the editor through SET_BLOCK_TYPE): the editor gets
 * the preset's new state and the live per-type memory, other hosts their BLOCK records. */
COLD_TEXT static void type_switch_notify(int result) {
    if (result != PT_OK && result != PT_SAME) return;
    PROTO_EACH_TARGET({
        send_fx_state_reply();
        if (result == PT_OK && g_proto.role == PROTO_ROLE_EDITOR) send_type_mem(PT_WIRE_LIVE);
    });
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
 *   tempo since v1.3.52: <div[14]> (tempo.h TEMPO_*) <bpm_x10 hi7 lo7> (the pedal's BPM), before the scalars
 *   dyneq since v1.3.61: <4 x 8B dyneq_band_t> (32 B), before the scalars
 *   nam_cal + eq_cut_ext since v1.3.62: <9 B nam_cal> <12 B eq_cut_ext>, before the scalars
 *   dly_duck_cc since v1.3.67: <1 B dly_duck_cc>, before the scalars
 *   frz_motion_cc since v1.3.68: <1 B frz_motion_cc>, before the scalars
 *   rev_ext since v1.3.71: <1 B reverb extras bits (REV_EXT_*)>, before the scalars
 *   dyneq per block since v1.3.73 (#79): <n> n x (<FX_* block> <32 B>), every Dynamic EQ block's
 *   own setting, before the scalars
 *   multiband eq per block since v1.3.77 (#92): <n_eq> n_eq x (<FX_* block> <32 B>), every
 *   Multiband EQ (sub-model 4..7) block's own setting, before the scalars */
    uint8_t out[5 + 4 + FX_NUM_BLOCKS + FX_NUM_BLOCKS * 6 + FX_NUM_BLOCKS + 9 + 2 + 24 + 32 + KNOB_MAP_WIRE + 2 + 1 + 4 + 5
                + 1 + FX_TIME_INSTANCES * MTAP_UNIT_WIRE + FX_NUM_BLOCKS + 2 + DYNEQ_BANDS * 8u
                + NAM_CAL_WIRE_LEN + EQ_CUT_EXT_WIRE_LEN + 1 + 1 + 1
                + 1 + FX_ASSIGNABLE_SLOTS * (1 + DYNEQ_WIRE_LEN)
                + 1 + FX_ASSIGNABLE_SLOTS * (1 + EQ_WIRE_LEN) + 7 + 4];
    int k = 0;
    out[k++] = 0xF0; out[k++] = 0x7D; out[k++] = 0x4E; out[k++] = 0x32; out[k++] = opcode;
    out[k++] = st->active_slot & 0x7Fu;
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
    out[k++] = st->cab1_ir_long & 0x0Fu;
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
    dyneq_to_wire(&st->dyneq, &out[k]);
    k += (int)DYNEQ_WIRE_LEN;
    k += nam_cal_to_wire(&st->nam_cal, &out[k]);
    k += eq_cut_ext_to_wire(&st->eq_cut_ext, &out[k]);
    out[k++] = st->fx_tone.dly_duck_cc & 0x7Fu;
    out[k++] = st->fx_tone.frz_motion_cc & 0x7Fu;
    out[k++] = rev_ext_valid(st->rev_ext) & REV_EXT_BITS;
    /* Each Dynamic EQ block's own setting: <n> n x (<block> <32 B>) */
    int n_at = k++;
    out[n_at] = 0u;
    for (uint8_t blk = 0u; blk < FX_NUM_BLOCKS; blk++) {
        if (!dsp_block_is_dyneq(st, blk)) continue;
        dyneq_cfg_t c;
        dsp_get_dyneq(scalars ? (int)st->active_slot : -1, (int)blk, &c);
        out[k++] = blk;
        dyneq_to_wire(&c, &out[k]);
        k += (int)DYNEQ_WIRE_LEN;
        out[n_at]++;
    }
    /* Each Multiband EQ block's own setting: <n_eq> n_eq x (<block> <32 B>) */
    int n_eq_at = k++;
    out[n_eq_at] = 0u;
    for (uint8_t blk = 0u; blk < FX_NUM_BLOCKS; blk++) {
        if (!dsp_block_is_multiband_eq(st, blk)) continue;
        eq_ext_cfg_t eqc;
        if (scalars && blk == FX_EQ && st->active_scene > 0u) eqc = st->eq_ext;
        else dsp_get_eq_ext(scalars ? (int)st->active_slot : -1, (int)blk, &eqc);
        out[k++] = blk;
        eq_to_wire(&eqc, &out[k]);
        k += (int)EQ_WIRE_LEN;
        out[n_eq_at]++;
    }
    if (scalars) {
        out[k++] = f_to_cc(st->gain);
        out[k++] = f_to_cc(st->bass);
        out[k++] = f_to_cc(st->mid);
        out[k++] = f_to_cc(st->treble);
        out[k++] = f_to_cc(st->volume);
        out[k++] = st->color_idx & 7u;
        out[k++] = route_wire7_cold(st->route_mode);
    }
    if (st->active_slot >= 128u) {
        out[k++] = (uint8_t)((st->active_slot >> 7) & 0x7Fu);
    }
    out[k++] = 0xF7;
    usb_midi_send_sysex(out, k);
}

/* Mix-type settings: a knob on one of these also switches its block on (above ~2%) and off (at 0),
 * the way the built-in ALT Delay / Reverb mix knobs always have. */
static int fx_param_is_mix(uint8_t blk, uint8_t pidx) {
    uint8_t model = dsp_state()->fx[blk].model;
    uint8_t cat = fx_effective_cat(blk, model);
    switch (cat) {
    case FXCAT_MOD: return fx_sub_model(model) < FXMOD_MODERN_STEREO && pidx == 2u;
    case FXCAT_MOD2: case FXCAT_DELAY: case FXCAT_REVERB: return pidx == 2u;
    case FXCAT_ACOUSTIC: return pidx == 0u;
    case FXCAT_FILTER: return pidx == 3u;
    default: return 0;
    }
}

/* Physical knob moved to `pos` (0..1) on the current layer (0=Bass, 1=Mid, 2=Treble, 3=Main):
 * drives the setting the active preset assigned to it, or the knob's built-in job (`fresh` = this
 * turn of the knob just started). */
COLD_TEXT static int select_scene_and_notify(uint8_t idx);
COLD_TEXT static void persist_ext_flags_debounce_save(void);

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
    case KNOB_EXT_OUT_LEVEL_L:
        if (st->out_level_l_cc != v) {
            st->out_level_l_cc = v;
            persist_ext_flags_debounce_save();
        }
        send_param_report(PARAM_OUT_LEVEL_L, v);
        break;
    case KNOB_EXT_OUT_LEVEL_R:
        if (st->out_level_r_cc != v) {
            st->out_level_r_cc = v;
            persist_ext_flags_debounce_save();
        }
        send_param_report(PARAM_OUT_LEVEL_R, v);
        break;
    default:
        if (pidx == 33u) {
            uint8_t sc = scene_from_knob_cc_hyst(v, st->scene_count, st->active_scene);
            if (sc != st->active_scene) {
                select_scene_and_notify(sc);
            }
        } else if (pidx >= 23u && pidx < 33u) {
            uint8_t bi = (uint8_t)(pidx - 23u);
            eq_ext_cfg_t cfg;
            dsp_get_eq_ext(-1, FX_EQ, &cfg);
            cfg.bands[bi].gain_cc = v;
            dsp_set_eq_ext_block(-1, FX_EQ, &cfg);
            autosave_note_edit(st->active_slot);
            send_fx_state_reply();
        }
        break;
    }
}

COLD_TEXT static float knob_current_pos(const dsp_state_t *st, uint8_t knob) {
    if (knob >= 4u) return -1.0f;
    if (st->stomp_mode == 4u) {
        if (knob == 3u && st->alt_layer) {
            return st->volume;
        }
        uint8_t blk = (st->pb_focus < FX_NUM_BLOCKS) ? st->pb_focus : FX_DRIVE;
        return (float)st->fx[blk].p[knob] / 127.0f;
    }
    knob_target_t t = knob_map_get(&st->knobs, st->alt_layer ? 1u : 0u, knob);
    if (t.block == KNOB_BLK_EXT && t.pidx < KNOB_EXT_COUNT) {
        switch (t.pidx) {
        case 0u:  return st->volume;
        case 1u:  return (float)st->input_trim_cc / 127.0f;
        case 2u:  return (float)st->hp_boost_cc / 127.0f;
        case 3u:  return (float)st->split.blend_cc / 127.0f;
        case 4u:  return (float)st->split.xover_cc / 127.0f;
        case 5u:  return (float)st->split.level_a / 127.0f;
        case 6u:  return (float)st->split.level_b / 127.0f;
        case 7u:  return (float)st->split.pan_a / 127.0f;
        case 8u:  return (float)st->split.pan_b / 127.0f;
        case 9u:  return (float)st->eq_cut.lo_cc / 127.0f;
        case 10u: return (float)st->eq_cut.hi_cc / 127.0f;
        case 11u: case 12u: case 13u: case 14u: case 15u: case 16u:
        case 17u: case 18u: case 19u: case 20u: case 21u: case 22u: {
            int unit = (t.pidx >= 17u) ? 1 : 0;
            uint8_t field = (uint8_t)(unit ? (t.pidx - 17u) : (t.pidx - 11u));
            const cab_mic_cfg_t *cfg = &st->cab_mic[unit];
            switch (field) {
            case 0u: return (float)cfg->mic1_pos / 127.0f;
            case 1u: return (float)cfg->mic1_dist / 127.0f;
            case 2u: return (float)cfg->mic2_pos / 127.0f;
            case 3u: return (float)cfg->mic2_dist / 127.0f;
            case 4u: return (float)cfg->mic_blend / 127.0f;
            default: return (float)cfg->room_mix / 127.0f;
            }
        }
        case KNOB_EXT_OUT_LEVEL_L: return (float)st->out_level_l_cc / 127.0f;
        case KNOB_EXT_OUT_LEVEL_R: return (float)st->out_level_r_cc / 127.0f;
        default:
            if (t.pidx == 33u) {
                return scene_to_knob_pos(st->active_scene, st->scene_count);
            }
            if (t.pidx >= 23u && t.pidx < 33u) {
                eq_ext_cfg_t cfg;
                dsp_get_eq_ext(-1, FX_EQ, &cfg);
                return (float)cfg.bands[t.pidx - 23u].gain_cc / 127.0f;
            }
            return -1.0f;
        }
    }
    if (t.block < FX_NUM_BLOCKS && t.pidx < 4u) {
        return (float)st->fx[t.block].p[t.pidx] / 127.0f;
    }
    if (knob == 3u) {
        return (!st->alt_layer) ? st->volume : st->gain;
    }
    if (!st->alt_layer) {
        uint8_t m = fx_sub_model(st->fx[FX_EQ].model);
        if (m == 4u) return dsp_eq_knob_current(knob);
        if (m == 5u || m == 6u) return -1.0f; /* relative 10-band tilt */
        if (knob == 0u) return st->bass;
        if (knob == 1u) return st->mid;
        return st->treble;
    }
    static const uint8_t ALT_BLOCK[KNOB_COUNT] = { FX_GATE, FX_COMP, FX_REVERB };
    static const uint8_t ALT_PIDX[KNOB_COUNT]  = { 0u, 0u, 2u };
    return (float)st->fx[ALT_BLOCK[knob]].p[ALT_PIDX[knob]] / 127.0f;
}

COLD_TEXT static void knob_turned(dsp_state_t *st, uint8_t knob, float pos, int fresh) {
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

COLD_TEXT static void ext_ctrl_moved(dsp_state_t *st, float pos) {
    uint8_t v = f_to_cc(pos);
    knob_target_t t = dsp_ext_ctrl_target(st);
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
    /* Default Built-in: Output block Master Volume. */
    apply_ext_knob(st, 0u, v, pos);
}

/* Preset switch asked for on the pedal (footswitch, controller, program change): edits of the outgoing
 * preset that auto-save hasn't written yet stay in its slot. */
static int switch_preset(int slot) {
    if (!cold_code_ready()) return 0;
    autosave_before_switch(dsp_state()->active_slot);
    return dsp_select_slot(slot);
}

COLD_TEXT static void preset_changed_reports(int pedal_slot);

/* Preset switch asked for on the pedal (footswitch, controller, Program Change): no-op when
 * already on `slot` so re-sending PC for the active preset preserves live MIDI CC states and
 * avoids an audio reload (matches app TonexIntent::SelectSlot, GitHub #206). Explicit reload
 * uses reload_slot_and_notify(); app SysEx 0x27 uses select_slot_for_app(). */
static void select_slot_and_notify(int slot) {
    if (slot == (int)dsp_state()->active_slot) return;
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
    for (int step = 1; step <= DSP_NUM_SLOTS; step++) {
        int cand = (st->active_slot + step) % DSP_NUM_SLOTS;
        if (dsp_slot_is_valid(cand)) {
            select_slot_and_notify(cand);
            return;
        }
    }
}

static void select_prev_valid_slot(void) {
    dsp_state_t *st = dsp_state();
    for (int step = 1; step <= DSP_NUM_SLOTS; step++) {
        int cand = (st->active_slot + DSP_NUM_SLOTS - step) % DSP_NUM_SLOTS;
        if (dsp_slot_is_valid(cand)) {
            select_slot_and_notify(cand);
            return;
        }
    }
}

/* Steps or jumps to a 15-slot bank (v1.4.44): dir = 0 direct jump to target_bank (0..9),
 * dir = +1 next populated bank, dir = -1 previous populated bank. Prefers keeping the same
 * offset within the bank if valid, else selects the first valid slot in that bank. */
COLD_TEXT static void select_bank_valid_slot(int target_bank, int dir) {
    dsp_state_t *st = dsp_state();
    int cur_bank = (int)st->active_slot / (int)MM_BANK_SLOTS;
    int offset   = (int)st->active_slot % (int)MM_BANK_SLOTS;
    int attempts = (dir == 0) ? 1 : (int)MM_NUM_BANKS;
    for (int step = 0; step < attempts; step++) {
        int b = (dir == 0)
            ? target_bank
            : (dir > 0 ? ((cur_bank + 1 + step) % (int)MM_NUM_BANKS)
                       : ((cur_bank + (int)MM_NUM_BANKS - 1 - step) % (int)MM_NUM_BANKS));
        if (b < 0 || b >= (int)MM_NUM_BANKS) return;
        int base = b * (int)MM_BANK_SLOTS;
        if (base + offset < DSP_NUM_SLOTS && dsp_slot_is_valid(base + offset)) {
            select_slot_and_notify(base + offset);
            return;
        }
        for (int k = 0; k < (int)MM_BANK_SLOTS && base + k < DSP_NUM_SLOTS; k++) {
            if (dsp_slot_is_valid(base + k)) {
                select_slot_and_notify(base + k);
                return;
            }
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
#ifndef TONEX_ONE_PLUS
    g_qspi_mux10 = IOMUXC_SW_MUX_CTL_PAD_GPIO_SD_B1_10;
    g_qspi_pad10 = IOMUXC_SW_PAD_CTL_PAD_GPIO_SD_B1_10;
    g_qspi_mux11 = IOMUXC_SW_MUX_CTL_PAD_GPIO_SD_B1_11;
    g_qspi_pad11 = IOMUXC_SW_PAD_CTL_PAD_GPIO_SD_B1_11;
    g_qspi_pins_saved = 1u;
#endif
}

COLD_TEXT static int qspi_ensure_ready(void) {
    if (!qspi_ro_get_info()->ready) {
        if (!qspi_ro_init(NULL)) return 0;
        qspi_save_pins();
#ifndef TONEX_ONE_PLUS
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
#endif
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
#ifdef TONEX_ONE_PLUS
    uint8_t  dst;
#endif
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
    (void)flash_owner_release(&g_flash_owner, FLASH_COMPARE);
#ifndef TONEX_ONE_PLUS
    IOMUXC_SW_MUX_CTL_PAD_GPIO_SD_B1_10 = g_fwcmp.mux10; /* codec I2C pins back */
    IOMUXC_SW_PAD_CTL_PAD_GPIO_SD_B1_10 = g_fwcmp.pad10;
    IOMUXC_SW_MUX_CTL_PAD_GPIO_SD_B1_11 = g_fwcmp.mux11;
    IOMUXC_SW_PAD_CTL_PAD_GPIO_SD_B1_11 = g_fwcmp.pad11;
#endif
#ifdef TONEX_ONE_PLUS
    uint8_t restore_all = !g_in_sysex_dispatch;
    usb_midi_set_tx_dst(g_fwcmp.dst ? g_fwcmp.dst : USB_MIDI_DST_USB);
#endif
    uint8_t r[7] = { 0xF0, 0x7D, 0x4E, 0x32, 0x6F, status, 0xF7 };
    usb_midi_send_sysex(r, sizeof(r));
#ifdef TONEX_ONE_PLUS
    if (restore_all) usb_midi_set_tx_dst(USB_MIDI_DST_ALL);
#endif
}

COLD_TEXT static void fw_compare_start(void) {
    if (!flash_owner_try_acquire(&g_flash_owner, FLASH_COMPARE)) {
        uint8_t r[7] = { 0xF0, 0x7D, 0x4E, 0x32, 0x6F, 3u, 0xF7 };
        usb_midi_send_sysex(r, sizeof(r));
        return;
    }
#ifdef TONEX_ONE_PLUS
    g_fwcmp.dst = g_sysex_rx_src;
#endif
#ifndef TONEX_ONE_PLUS
    g_fwcmp.mux10 = IOMUXC_SW_MUX_CTL_PAD_GPIO_SD_B1_10;
    g_fwcmp.pad10 = IOMUXC_SW_PAD_CTL_PAD_GPIO_SD_B1_10;
    g_fwcmp.mux11 = IOMUXC_SW_MUX_CTL_PAD_GPIO_SD_B1_11;
    g_fwcmp.pad11 = IOMUXC_SW_PAD_CTL_PAD_GPIO_SD_B1_11;
#endif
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
#ifdef TONEX_ONE_PLUS_BLE_CENTRAL
    } else if (g_fwcmp.stage == 1u) {
#else
    } else {
#endif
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
        if (g_fwcmp.pos >= g_fwcmp.cold_len) {
#ifdef TONEX_ONE_PLUS_BLE_CENTRAL
            uint32_t hcd_len = 0u, hcd_crc = 0u;
            const uint8_t *hcd = sdram_cybt_hcd(&hcd_len, &hcd_crc);
            uint32_t hdr[4];
            if (!qspi_ro_read(CYBT_HCD_FLASH_OFFSET, (uint8_t *)hdr, sizeof(hdr))) {
                fw_compare_finish(3u);
                return;
            }
            if (hcd && hcd_len > 0u) {
                if (hdr[0] != CYBT_HCD_MAGIC || hdr[1] != hcd_len || hdr[2] != hcd_crc) {
                    fw_compare_finish(1u);
                    return;
                }
                g_fwcmp.stage = 2u;
                g_fwcmp.pos = 0u;
                return;
            }
            if (hdr[0] == CYBT_HCD_MAGIC) {
                fw_compare_finish(1u);
                return;
            }
#endif
            fw_compare_finish(0u);
        }
#ifdef TONEX_ONE_PLUS_BLE_CENTRAL
    } else {
        uint32_t hcd_len = 0u, hcd_crc = 0u;
        const uint8_t *hcd = sdram_cybt_hcd(&hcd_len, &hcd_crc);
        if (!hcd || g_fwcmp.pos >= hcd_len) { fw_compare_finish(0u); return; }
        uint32_t n = hcd_len - g_fwcmp.pos;
        if (n > sizeof(buf)) n = sizeof(buf);
        if (!qspi_ro_read(CYBT_HCD_FLASH_OFFSET + 16u + g_fwcmp.pos, buf, n)) { fw_compare_finish(3u); return; }
        if (memcmp(buf, hcd + g_fwcmp.pos, n) != 0) { fw_compare_finish(1u); return; }
        g_fwcmp.pos += n;
        if (g_fwcmp.pos >= hcd_len) fw_compare_finish(0u);
#endif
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

/* v1.3.74-pedal.8 (#25): the colour order of each LED (board_led_set_order), after the limiter.
 * Older firmware erases it on a header save (the LEDs then go back to the usual order).
 * v1.3.74/75 wrote "LED1" on every header save, so an all-zero LED1 only means "never set".
 * From v1.3.76 only an order the user saved is stored, as "LED2"; without one, the ALT LED's
 * order is read from its fingerprint at boot (board_led_detect_alt_order). */
#define PERSIST_LED_MAGIC_V1 0x3144454Cu /* "LED1" */
#define PERSIST_LED_MAGIC    0x3244454Cu /* "LED2" */
typedef struct {
    uint32_t magic;
    uint8_t  order[4];                   /* BASS, MID, TREBLE, ALT: 0..BOARD_LED_ORDERS-1 */
    uint32_t crc32;                      /* CRC32 over all bytes before crc32 */
} openrig_persist_led_t;

/* v1.4.0: active/AB/extended slots expanded to 0..149, stored after LED order in the header sector
 * so v1 openrig_persist_hdr_t stays 100% binary-compatible. */
#define PERSIST_V16_MAGIC  0x31363156u /* "V161" */
#define PERSIST_V16B_MAGIC 0x32363156u /* "V162" */
#define PERSIST_V16C_MAGIC 0x33363156u /* "V163" */
typedef struct {
    uint32_t magic;
    uint8_t  active_slot;
    uint8_t  ab_slot_a;
    uint8_t  ab_slot_b;
    uint8_t  reserved;
    uint8_t  ext_slots[16];
    uint32_t autosave_bits[5];
    uint32_t crc32;
} openrig_persist_v16_t;

/* v1.6 Usability #1/#2: footswitch mode mask/order and full hold action/arg (appended so V161 stays intact). */
typedef struct {
    uint32_t magic;
    uint8_t  fs_mode_mask;
    uint8_t  fs_mode_order[5];
    uint8_t  stomp_hold_action;
    uint8_t  stomp_hold_arg;
    uint32_t crc32;
} openrig_persist_v16b_t;

/* Footswitch ergonomics options (appended after V162 so existing V162 CRC stays intact). */
typedef struct {
    uint32_t magic;
    uint8_t  fs_trigger_mode;
    uint8_t  fs_active_action;
    uint8_t  ext_cycle_bank;
    uint8_t  ext_ctrl_mode;
    uint32_t crc32;
} openrig_persist_v16c_t;

/* Global runtime DSP audio mode (appended after V163 so existing V163 CRC stays intact). */
#define PERSIST_AMODE_MAGIC 0x31444D41u /* "AMD1" */
typedef struct {
    uint32_t magic;
    uint8_t  mode;      /* 0 = Low Latency (12 smp / OSR 4), 1 = High Headroom (48 smp / OSR 1) */
    uint8_t  reserved[3];
    uint32_t crc32;
} openrig_persist_amode_t;

typedef struct {
    openrig_persist_hdr_t   hdr;
    openrig_persist_ext_t   ext;
    openrig_persist_out_t   out;
    openrig_persist_tmp_t   tmp;
    openrig_persist_lim_t   lim;
    openrig_persist_led_t   led;
    openrig_persist_v16_t   v16;
    openrig_persist_v16b_t  v16b;
    openrig_persist_v16c_t  v16c;
    openrig_persist_amode_t amode;
} openrig_persist_sector_t;

_Static_assert(sizeof(openrig_persist_sector_t) <= 4096u, "openrig_persist_sector_t exceeds 4 KB flash sector");

COLD_TEXT static void persist_amode_fill(openrig_persist_amode_t *a) {
    memset(a, 0, sizeof(*a));
    a->magic = PERSIST_AMODE_MAGIC;
    a->mode  = (uint8_t)(DSP_AUDIO_MODE & 1u);
    a->crc32 = qspi_crc32((const uint8_t *)a, (uint32_t)offsetof(openrig_persist_amode_t, crc32));
}

COLD_TEXT static int persist_amode_valid(const openrig_persist_amode_t *a) {
    return a->magic == PERSIST_AMODE_MAGIC &&
           a->mode <= AUDIO_MODE_HIGH_HEADROOM &&
           a->crc32 == qspi_crc32((const uint8_t *)a, (uint32_t)offsetof(openrig_persist_amode_t, crc32));
}

COLD_TEXT static int persist_amode_same(const openrig_persist_amode_t *a) {
    openrig_persist_amode_t now;
    persist_amode_fill(&now);
    return persist_amode_valid(a) && memcmp(a, &now, sizeof(now)) == 0;
}

COLD_TEXT static void persist_v16c_fill(openrig_persist_v16c_t *v) {
    const dsp_state_t *st = dsp_state();
    memset(v, 0, sizeof(*v));
    v->magic            = PERSIST_V16C_MAGIC;
    v->fs_trigger_mode  = fs_trigger_mode_sanitize(st->fs_trigger_mode);
    v->fs_active_action = fs_active_action_sanitize(st->fs_active_action);
    v->ext_cycle_bank   = fs_cycle_bank_sanitize(st->ext_cycle_bank);
    v->ext_ctrl_mode    = fs_ext_jack_mode_sanitize(st->ext_ctrl_mode);
    v->crc32            = qspi_crc32((const uint8_t *)v, (uint32_t)offsetof(openrig_persist_v16c_t, crc32));
}

COLD_TEXT static int persist_v16c_valid(const openrig_persist_v16c_t *v) {
    return v->magic == PERSIST_V16C_MAGIC &&
           v->crc32 == qspi_crc32((const uint8_t *)v, (uint32_t)offsetof(openrig_persist_v16c_t, crc32));
}

COLD_TEXT static int persist_v16c_same(const openrig_persist_v16c_t *v) {
    openrig_persist_v16c_t now;
    persist_v16c_fill(&now);
    return persist_v16c_valid(v) && memcmp(v, &now, sizeof(now)) == 0;
}

COLD_TEXT static void persist_v16b_fill(openrig_persist_v16b_t *v) {
    const dsp_state_t *st = dsp_state();
    memset(v, 0, sizeof(*v));
    v->magic = PERSIST_V16B_MAGIC;
    v->fs_mode_mask = fs_mode_mask_sanitize(st->fs_mode_mask);
    fs_mode_order_sanitize(v->fs_mode_order, st->fs_mode_order);
    v->stomp_hold_action = (st->stomp_hold_action <= 7u) ? st->stomp_hold_action : 0u;
    v->stomp_hold_arg = st->stomp_hold_arg & 0x7Fu;
    v->crc32 = qspi_crc32((const uint8_t *)v, (uint32_t)offsetof(openrig_persist_v16b_t, crc32));
}

COLD_TEXT static int persist_v16b_valid(const openrig_persist_v16b_t *v) {
    return v->magic == PERSIST_V16B_MAGIC &&
           v->crc32 == qspi_crc32((const uint8_t *)v, (uint32_t)offsetof(openrig_persist_v16b_t, crc32));
}

COLD_TEXT static int persist_v16b_same(const openrig_persist_v16b_t *v) {
    openrig_persist_v16b_t now;
    persist_v16b_fill(&now);
    return persist_v16b_valid(v) && memcmp(v, &now, sizeof(now)) == 0;
}

COLD_TEXT static void persist_v16_fill(openrig_persist_v16_t *v) {
    const dsp_state_t *st = dsp_state();
    memset(v, 0, sizeof(*v));
    v->magic       = PERSIST_V16_MAGIC;
    v->active_slot = st->active_slot;
    v->ab_slot_a   = st->ab_slot_a;
    v->ab_slot_b   = st->ab_slot_b;
    memcpy(v->ext_slots, st->ext_slots, 16u);
    autosave_saved_bits(v->autosave_bits);
    v->crc32       = qspi_crc32((const uint8_t *)v, (uint32_t)offsetof(openrig_persist_v16_t, crc32));
}

COLD_TEXT static int persist_v16_valid(const openrig_persist_v16_t *v) {
    return v->magic == PERSIST_V16_MAGIC &&
           v->crc32 == qspi_crc32((const uint8_t *)v, (uint32_t)offsetof(openrig_persist_v16_t, crc32));
}

COLD_TEXT static int persist_v16_same(const openrig_persist_v16_t *v) {
    openrig_persist_v16_t now;
    persist_v16_fill(&now);
    return persist_v16_valid(v) && memcmp(v, &now, sizeof(now)) == 0;
}

/* Shared non-reentrant persist sector staging buffer in .usbdma (keeps ~700 B off DTCM stack
 * during persist_save_to_flash / persist_save_header_settings / persist_restore_presets). */
static openrig_persist_sector_t g_persist_sec __attribute__((section(".usbdma"), aligned(4)));

COLD_TEXT static void persist_lim_fill(openrig_persist_lim_t *l) {
    const dsp_state_t *st = dsp_state();
    memset(l, 0, sizeof(*l));
    l->magic       = PERSIST_LIM_MAGIC;
    l->enabled     = st->out_lim_en ? 1u : 0u;
    l->ceil_cc     = st->out_lim_ceil_cc & 0x7Fu;
    /* v1.4.45 (#197): XOR with 96 (0.0 dB unity) so existing 0x00 bytes decode to 96. */
    l->reserved[0] = (uint8_t)((st->out_level_l_cc & 0x7Fu) ^ PARAM_OUT_LR_UNITY_CC);
    l->reserved[1] = (uint8_t)((st->out_level_r_cc & 0x7Fu) ^ PARAM_OUT_LR_UNITY_CC);
    l->crc32       = qspi_crc32((const uint8_t *)l, (uint32_t)offsetof(openrig_persist_lim_t, crc32));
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
    if (persist_lim_valid(l)) {
        dsp_set_out_limiter(l->enabled, l->ceil_cc);
        dsp_state_t *st = dsp_state();
        st->out_level_l_cc = (uint8_t)((l->reserved[0] ^ PARAM_OUT_LR_UNITY_CC) & 0x7Fu);
        st->out_level_r_cc = (uint8_t)((l->reserved[1] ^ PARAM_OUT_LR_UNITY_CC) & 0x7Fu);
    }
}

/* The colour order was saved by the user (LED check, or the app putting a remembered one back), not
 * read from the LED fingerprint: only then is it stored. */
static uint8_t g_led_order_saved;

COLD_TEXT static void persist_led_fill(openrig_persist_led_t *l) {
    memset(l, 0, sizeof(*l));
    if (!g_led_order_saved) return; /* no record: the next boot reads the fingerprint again */
    l->magic = PERSIST_LED_MAGIC;
    for (int i = 0; i < 4; i++) l->order[i] = board_led_get_order(i);
    l->crc32 = qspi_crc32((const uint8_t *)l, (uint32_t)offsetof(openrig_persist_led_t, crc32));
}

/* A stored order the user set: LED2, or an LED1 that isn't all zero (v1.3.74/75 only wrote a
 * non-zero order after an LED check). */
COLD_TEXT static int persist_led_valid(const openrig_persist_led_t *l) {
    if (l->magic != PERSIST_LED_MAGIC && l->magic != PERSIST_LED_MAGIC_V1) return 0;
    if (l->crc32 != qspi_crc32((const uint8_t *)l, (uint32_t)offsetof(openrig_persist_led_t, crc32))) return 0;
    if (l->magic == PERSIST_LED_MAGIC) return 1;
    return (l->order[0] | l->order[1] | l->order[2] | l->order[3]) != 0u;
}

COLD_TEXT static int persist_led_same(const openrig_persist_led_t *l) {
    if (!g_led_order_saved) return !persist_led_valid(l);
    openrig_persist_led_t now;
    persist_led_fill(&now);
    return memcmp(l, &now, sizeof(now)) == 0;
}

/* A saved order wins over the one the boot read from the ALT LED's fingerprint. */
COLD_TEXT static void persist_led_load(const openrig_persist_led_t *l) {
    if (!persist_led_valid(l)) return;
    for (int i = 0; i < 4; i++) board_led_set_order(i, l->order[i]);
    g_led_order_saved = 1u;
}

static uint16_t g_saved_bpm_x10 = TEMPO_X10_DEFAULT;

COLD_TEXT static void persist_tmp_fill(openrig_persist_tmp_t *t) {
    memset(t, 0, sizeof(*t));
    t->magic = PERSIST_TMP_MAGIC;
    t->bpm_x10 = g_saved_bpm_x10;
    t->crc32 = qspi_crc32((const uint8_t *)t, (uint32_t)offsetof(openrig_persist_tmp_t, crc32));
}

COLD_TEXT static int persist_tmp_valid(const openrig_persist_tmp_t *t) {
    return t->magic == PERSIST_TMP_MAGIC &&
           t->crc32 == qspi_crc32((const uint8_t *)t, (uint32_t)offsetof(openrig_persist_tmp_t, crc32));
}

COLD_TEXT static int persist_tmp_same(const openrig_persist_tmp_t *t) {
    return persist_tmp_valid(t) && t->bpm_x10 == g_saved_bpm_x10;
}

COLD_TEXT static void persist_tmp_load(const openrig_persist_tmp_t *t) {
    if (persist_tmp_valid(t)) dsp_set_bpm(t->bpm_x10); /* else dsp_init's 120 BPM */
    g_saved_bpm_x10 = dsp_state()->bpm_x10;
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

/* ext.reserved[0]: bit 0 the 3-second hold's action, bits 1-2 Pedal Lock (v1.3.70; v1.3.74 the knob
 * lock, 0 / 1; older firmware reads bit 0 only and writes the rest as 0, i.e. unlocked). */
static uint8_t persist_ext_flags(const dsp_state_t *st) {
    return (uint8_t)((st->stomp_hold_action & 1u) |
                     ((st->pedal_lock & 3u) << 1) |
                     ((st->knob_pickup ? 1u : 0u) << 3) |
                     ((st->input_pad ? 1u : 0u) << 4) |
                     ((st->out_bal_mono ? 1u : 0u) << 5) |
                     ((st->out_lr_split ? 1u : 0u) << 6));
}

COLD_TEXT static uint8_t persist_mm2_fill_legacy(midi_map_entry_t dst_map[MIDI_MAP_MAX],
                                                 midi_fb_t dst_fb[MIDI_MAP_MAX]) {
    memset(dst_map, 0, MIDI_MAP_MAX * sizeof(midi_map_entry_t));
    memset(dst_fb, 0, MIDI_MAP_MAX * sizeof(midi_fb_t));
    const midi_map_ram_t *mm = g_mm;
    if (!mm) return 0u;
    uint8_t mc = 0u;
    for (uint16_t i = 0u; i < g_midi_map_count && mc < MIDI_MAP_MAX; i++) {
        if (mm->scope[i] == MM_SCOPE_GLOBAL) {
            dst_map[mc] = mm->map[i];
            dst_fb[mc]  = mm->fb[i];
            mc++;
        }
    }
    return mc;
}

COLD_TEXT static void persist_mm2_fill(openrig_persist_mm2_t *m) {
    memset(m, 0, sizeof(*m));
    m->magic = PERSIST_MM2_MAGIC;
    const midi_map_ram_t *mm = g_mm;
    uint16_t cnt = (mm && g_midi_map_count <= MIDI_MAP_V2_MAX) ? g_midi_map_count : 0u;
    m->count = cnt;
    if (cnt > 0u) {
        memcpy(m->map, mm->map, (size_t)cnt * sizeof(midi_map_entry_t));
        memcpy(m->fb, mm->fb, (size_t)cnt * sizeof(midi_fb_t));
        memcpy(m->scope, mm->scope, (size_t)cnt);
    }
    m->crc32 = qspi_crc32((const uint8_t *)m, (uint32_t)offsetof(openrig_persist_mm2_t, crc32));
}

COLD_TEXT static int persist_mm2_valid(const openrig_persist_mm2_t *m) {
    return m->magic == PERSIST_MM2_MAGIC && m->count <= MIDI_MAP_V2_MAX &&
           m->crc32 == qspi_crc32((const uint8_t *)m, (uint32_t)offsetof(openrig_persist_mm2_t, crc32));
}

COLD_TEXT static int persist_mm2_same_on_flash(void) {
    midi_map_ram_t *mm = midi_map_ram_ensure();
    if (!mm) return 0;
    persist_mm2_fill(&mm->persist_buf);
    if (!qspi_ro_read(PRESET_V2_MIDIMAP_OFF, (uint8_t *)&mm->persist_rd, (uint32_t)sizeof(mm->persist_rd))) {
        return 0;
    }
    return persist_mm2_valid(&mm->persist_rd) &&
           memcmp(&mm->persist_rd, &mm->persist_buf, sizeof(mm->persist_buf)) == 0;
}

COLD_TEXT static int persist_mm2_write_now(void) {
    midi_map_ram_t *mm = midi_map_ram_ensure();
    if (!mm) return 0;
    persist_mm2_fill(&mm->persist_buf);
    return qspi_write_sector_verified(PRESET_V2_MIDIMAP_OFF, (const uint8_t *)&mm->persist_buf,
                                      (uint32_t)sizeof(mm->persist_buf)) != 0;
}

COLD_TEXT static void persist_ext_fill(openrig_persist_ext_t *x, uint8_t mc, const midi_fb_t *fb_src) {
    dsp_state_t *st = dsp_state();
    memset(x, 0, sizeof(*x));
    x->magic = PERSIST_EXT_MAGIC;
    x->count = mc;
    x->reserved[0] = persist_ext_flags(st);
    x->reserved[1] = (uint8_t)(st->stomp_lock_mask & 0xFFu);
    x->reserved[2] = (uint8_t)((st->stomp_lock_mask >> 8) & 0xFFu);
    if (mc > 0u && fb_src) {
        memcpy(x->fb, fb_src, (size_t)mc * sizeof(midi_fb_t));
    }
    x->crc32 = qspi_crc32((const uint8_t *)x, (uint32_t)offsetof(openrig_persist_ext_t, crc32));
}

static int persist_ext_valid(const openrig_persist_ext_t *x, uint8_t mc) {
    return x->magic == PERSIST_EXT_MAGIC && x->count == mc &&
           x->crc32 == qspi_crc32((const uint8_t *)x, (uint32_t)offsetof(openrig_persist_ext_t, crc32));
}

#define COLD_FLASH_FLAG_ADDR  0x2027FFE0u
#define COLD_FLASH_FLAG_MAGIC 0x464C5348u /* "FLSH" stamped by boot_stub.c on cold QSPI boot */

/* Auto-save settings read from the header at boot (handed to autosave_init_bits). */
static uint8_t  g_boot_autosave_en;
static uint32_t g_boot_autosave_bits[5];
#ifdef DSP_RUNTIME_AUDIO_MODE
static uint8_t  g_boot_audio_mode;
#endif
/* Scoped permission ONLY around Step 3 first-time installation finalization from RAM. */
static uint8_t  g_install_finalize_write;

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
COLD_TEXT static void persist_read_sector_tail(int from_flash, uint32_t base_off) {
    const uint32_t tail_off = (uint32_t)offsetof(openrig_persist_sector_t, ext);
    const uint32_t tail_len = (uint32_t)sizeof(openrig_persist_sector_t) - tail_off;
    uint8_t *dst = ((uint8_t *)&g_persist_sec) + tail_off;
    if (from_flash) {
        memcpy(dst, (const void *)(0x60000000u + base_off + tail_off), tail_len);
    } else if (!qspi_ro_read(base_off + tail_off, dst, tail_len)) {
        memset(dst, 0, tail_len);
    }
}

COLD_TEXT static void persist_restore_presets(int from_flash) {
    openrig_persist_hdr_t *hdr  = &g_persist_sec.hdr;
    openrig_persist_ext_t *ext  = &g_persist_sec.ext;
    openrig_persist_out_t *outm = &g_persist_sec.out;
    openrig_persist_tmp_t *tmpm = &g_persist_sec.tmp;
    openrig_persist_lim_t *limm = &g_persist_sec.lim;
    openrig_persist_led_t *ledm = &g_persist_sec.led;
    openrig_persist_v16_t *v16m = &g_persist_sec.v16;
    memset(&g_persist_sec, 0, sizeof(g_persist_sec));

    int hdr_ok = 0;
    int legacy_pool_ok = 0;
    int v2_settings_ok = 0;
    if (from_flash) {
        const volatile uint32_t *orbg = (const volatile uint32_t *)(0x60000000u + QSPI_OPENRIG_MAGIC_OFF);
        if (*orbg != QSPI_OPENRIG_MAGIC) return;

        /* 1. Try v2 global settings sector at PRESET_V2_SETTINGS_OFF (0x00430000) first. */
        memcpy(hdr, (const void *)(0x60000000u + PRESET_V2_SETTINGS_OFF), sizeof(*hdr));
        if (hdr->magic == PERSIST_HDR_MAGIC &&
            hdr->version == PERSIST_HDR_VERSION &&
            hdr->pool_size == QSPI_PERSIST_POOL_LEN &&
            qspi_crc32((const uint8_t *)hdr, (uint32_t)offsetof(openrig_persist_hdr_t, hdr_crc32)) == hdr->hdr_crc32) {
            hdr_ok = 1;
            v2_settings_ok = 1;
            persist_read_sector_tail(1, PRESET_V2_SETTINGS_OFF);
        }

        /* 2. Always check legacy 0x00100000/0x00110000 pool CRC for one-time migration even if v2
         *    settings at 0x00430000 were already saved before the first preset flush. */
        {
            openrig_persist_hdr_t leg_hdr;
            memcpy(&leg_hdr, (const void *)(0x60000000u + QSPI_PERSIST_HDR_OFF), sizeof(leg_hdr));
            if (leg_hdr.magic == PERSIST_HDR_MAGIC &&
                leg_hdr.version == PERSIST_HDR_VERSION &&
                leg_hdr.pool_size == QSPI_PERSIST_POOL_LEN &&
                qspi_crc32((const uint8_t *)&leg_hdr, (uint32_t)offsetof(openrig_persist_hdr_t, hdr_crc32)) == leg_hdr.hdr_crc32) {
                {
                    uint32_t crc = 0xFFFFFFFFu;
                    for (uint32_t off = 0u; off < QSPI_PERSIST_POOL_LEN; off += 4096u) {
                        const volatile uint32_t *src = (const volatile uint32_t *)(0x60000000u + QSPI_PERSIST_POOL_OFF + off);
                        uint32_t *dst = (uint32_t *)g_fw_sec_buf;
                        for (uint32_t j = 0u; j < 1024u; j++) dst[j] = src[j];
                        crc = qspi_crc32_update(crc, g_fw_sec_buf, 4096u);
                    }
                    legacy_pool_ok = ((~crc) == leg_hdr.pool_crc32);
                }
                if (!v2_settings_ok) {
                    *hdr = leg_hdr;
                    hdr_ok = 1;
                    persist_read_sector_tail(1, QSPI_PERSIST_HDR_OFF);
                }
            }
        }
    } else {
        if (!qspi_ensure_ready() || qspi_is_openrig_installed() != 1) return;
        if (qspi_ro_read(PRESET_V2_SETTINGS_OFF, (uint8_t *)hdr, (uint32_t)sizeof(*hdr)) &&
            hdr->magic == PERSIST_HDR_MAGIC &&
            hdr->version == PERSIST_HDR_VERSION &&
            hdr->pool_size == QSPI_PERSIST_POOL_LEN &&
            qspi_crc32((const uint8_t *)hdr, (uint32_t)offsetof(openrig_persist_hdr_t, hdr_crc32)) == hdr->hdr_crc32) {
            hdr_ok = 1;
            v2_settings_ok = 1;
            persist_read_sector_tail(0, PRESET_V2_SETTINGS_OFF);
        }
        {
            openrig_persist_hdr_t leg_hdr;
            if (qspi_ro_read(QSPI_PERSIST_HDR_OFF, (uint8_t *)&leg_hdr, (uint32_t)sizeof(leg_hdr)) &&
                leg_hdr.magic == PERSIST_HDR_MAGIC &&
                leg_hdr.version == PERSIST_HDR_VERSION &&
                leg_hdr.pool_size == QSPI_PERSIST_POOL_LEN &&
                qspi_crc32((const uint8_t *)&leg_hdr, (uint32_t)offsetof(openrig_persist_hdr_t, hdr_crc32)) == leg_hdr.hdr_crc32) {
                if (!preset_store_flash_valid()) {
                    uint32_t crc = 0xFFFFFFFFu;
                    int read_ok = 1;
                    for (uint32_t off = 0u; off < QSPI_PERSIST_POOL_LEN; off += 4096u) {
                        if (!qspi_ro_read(QSPI_PERSIST_POOL_OFF + off, g_fw_sec_buf, 4096u)) {
                            read_ok = 0;
                            break;
                        }
                        crc = qspi_crc32_update(crc, g_fw_sec_buf, 4096u);
                    }
                    legacy_pool_ok = read_ok && ((~crc) == leg_hdr.pool_crc32);
                }
                if (!v2_settings_ok) {
                    *hdr = leg_hdr;
                    hdr_ok = 1;
                    persist_read_sector_tail(0, QSPI_PERSIST_HDR_OFF);
                }
            }
        }
    }

    /* Always attempt v2 load (OPS2 at 0x00200000) independently of legacy 0x00100000 validity. */
    if (!preset_store_ready()) (void)preset_store_init();
    int load_res = preset_store_load_or_migrate(from_flash, legacy_pool_ok);
    dsp_sync_store_ptrs();
    if (load_res == PRESET_LOAD_NONE) {
        dsp_init();
        pt_set_boot_from_flash(from_flash);
        return;
    }

    if (!hdr_ok) {
        /* Valid v2 presets exist even without a settings sector: load first valid slot cleanly. */
        pt_load_flash(from_flash);
        for (int s = 0; s < DSP_NUM_SLOTS; s++) {
            if (dsp_slot_is_valid(s)) {
                dsp_select_slot(s);
                return;
            }
        }
        dsp_init();
        pt_set_boot_from_flash(from_flash);
        return;
    }

    dsp_state_t *st = dsp_state();
    st->stomp_mode      = (hdr->stomp_mode <= 4u) ? hdr->stomp_mode : 0u;
    st->ab_slot_a       = hdr->ab_slot_a & 0x0Fu;
    st->ab_slot_b       = hdr->ab_slot_b & 0x0Fu;
    st->vol_follow_knob = hdr->vol_follow_knob ? 1u : 0u;
    st->hp_boost_cc     = hdr->hp_boost_cc & 0x7Fu;
    st->input_trim_cc   = hdr->input_trim_cc & 0x7Fu;
    st->trails_en       = hdr->trails_en ? 1u : 0u;
    persist_out_load(outm);
    persist_tmp_load(tmpm);
    persist_lim_load(limm);
    persist_led_load(ledm);
    st->tuner_hold_en   = hdr->tuner_hold_en ? 1u : 0u;
    st->tuner_mute      = hdr->tuner_mute ? 1u : 0u;
    g_boot_autosave_en      = (hdr->autosave_en == 1u) ? 1u : 0u;
    memset(g_boot_autosave_bits, 0, sizeof(g_boot_autosave_bits));
    g_boot_autosave_bits[0] = (uint32_t)(hdr->autosave_saved[0] | ((uint16_t)hdr->autosave_saved[1] << 8));

    uint8_t mc = hdr->midi_map_count;
    if (mc > MIDI_MAP_MAX) mc = (uint8_t)MIDI_MAP_MAX;
    midi_map_ram_t *mm = midi_map_ram_ensure();
    g_midi_map_count = 0u;
    int ext_ok = persist_ext_valid(ext, mc);
    if (ext_ok) {
        if (!persist_v16b_valid(&g_persist_sec.v16b)) {
            st->stomp_hold_action = ext->reserved[0] & 1u;
        }
        st->pedal_lock = (uint8_t)(((ext->reserved[0] >> 1) & 3u) != 0u); /* v1.3.70-73 level 2: locked */
        st->knob_pickup = (uint8_t)((ext->reserved[0] >> 3) & 1u);
        st->input_pad   = (uint8_t)((ext->reserved[0] >> 4) & 1u);
        st->out_bal_mono = (uint8_t)((ext->reserved[0] >> 5) & 1u);
        st->out_lr_split = (uint8_t)((ext->reserved[0] >> 6) & 1u);
        st->stomp_lock_mask   = (uint16_t)(ext->reserved[1] | ((uint16_t)ext->reserved[2] << 8));
    }
    if (mm) {
        int mm2_read = 0;
        if (from_flash) {
            /* Cold QSPI boot reads via FlexSPI1 AHB before qspi_ro_init() runs (same as hdr/tail). */
            memcpy(&mm->persist_rd, (const void *)(0x60000000u + PRESET_V2_MIDIMAP_OFF), sizeof(mm->persist_rd));
            mm2_read = 1;
        } else {
            mm2_read = qspi_ro_read(PRESET_V2_MIDIMAP_OFF, (uint8_t *)&mm->persist_rd, (uint32_t)sizeof(mm->persist_rd));
        }
        int mm2_ok = mm2_read && persist_mm2_valid(&mm->persist_rd);
        if (mm2_ok) {
            g_midi_map_count = mm->persist_rd.count;
            if (g_midi_map_count > 0u) {
                memcpy(mm->map, mm->persist_rd.map, (size_t)g_midi_map_count * sizeof(midi_map_entry_t));
                memcpy(mm->fb, mm->persist_rd.fb, (size_t)g_midi_map_count * sizeof(midi_fb_t));
                for (uint16_t i = 0u; i < g_midi_map_count; i++) {
                    uint8_t sc = mm->persist_rd.scope[i];
                    mm->scope[i] = (sc < (uint8_t)DSP_NUM_SLOTS) ? sc : MM_SCOPE_GLOBAL;
                }
            }
        } else if (mc > 0u) {
            g_midi_map_count = mc;
            memcpy(mm->map, hdr->midi_map, (size_t)mc * sizeof(midi_map_entry_t));
            memset(mm->fb, 0, sizeof(mm->fb));
            if (ext_ok) memcpy(mm->fb, ext->fb, (size_t)mc * sizeof(midi_fb_t));
            memset(mm->scope, MM_SCOPE_GLOBAL, (size_t)mc);
        }
        memset(mm->fb_sent, 0xFF, sizeof(mm->fb_sent));
#ifdef TONEX_ONE_PLUS_BLE_CENTRAL
        memset(mm->fb_sent_ble, 0xFF, sizeof(mm->fb_sent_ble));
#endif
    }

    uint8_t target = hdr->active_slot & 0x0Fu;
    const uint8_t *ext_slots = hdr->ext_slots;
    if (persist_v16_valid(v16m)) {
        if (v16m->active_slot < (uint8_t)DSP_NUM_SLOTS) target = v16m->active_slot;
        if (v16m->ab_slot_a < (uint8_t)DSP_NUM_SLOTS)   st->ab_slot_a = v16m->ab_slot_a;
        if (v16m->ab_slot_b < (uint8_t)DSP_NUM_SLOTS)   st->ab_slot_b = v16m->ab_slot_b;
        ext_slots = v16m->ext_slots;
        memcpy(g_boot_autosave_bits, v16m->autosave_bits, sizeof(g_boot_autosave_bits));
    }
    if (persist_v16b_valid(&g_persist_sec.v16b)) {
        dsp_set_fs_mode_cfg(g_persist_sec.v16b.fs_mode_mask, g_persist_sec.v16b.fs_mode_order);
        dsp_set_stomp_hold_cfg(g_persist_sec.v16b.stomp_hold_action, g_persist_sec.v16b.stomp_hold_arg);
    }
    if (persist_v16c_valid(&g_persist_sec.v16c)) {
        dsp_set_fs_opts_cfg(g_persist_sec.v16c.fs_trigger_mode,
                            g_persist_sec.v16c.fs_active_action,
                            g_persist_sec.v16c.ext_cycle_bank);
        dsp_set_ext_ctrl_mode(g_persist_sec.v16c.ext_ctrl_mode);
    }
    pt_load_flash(from_flash); /* per-type memory (v1.3.55), before a slot goes live */
    int picked = 1;
    if (!dsp_select_slot((int)target)) {
        picked = 0;
        for (int s = 0; s < DSP_NUM_SLOTS; s++) {
            if (dsp_slot_is_valid(s)) {
                dsp_select_slot(s);
                picked = 1;
                break;
            }
        }
        if (!picked) dsp_init();
    }
#ifdef DSP_RUNTIME_AUDIO_MODE
    if (persist_amode_valid(&g_persist_sec.amode) &&
        (dsp_audio_mode_supported_mask() & (uint8_t)(1u << g_persist_sec.amode.mode)) != 0u &&
        g_persist_sec.amode.mode != DSP_AUDIO_MODE) {
        g_boot_audio_mode = g_persist_sec.amode.mode;
        dsp_audio_mode_set_vars(g_boot_audio_mode);
        dsp_on_audio_mode_change();
        if (from_flash) (void)codec_set_audio_mode(g_boot_audio_mode);
    }
#endif
    if (!picked) return;
    dsp_set_ext_stomp_cfg(hdr->ext_count, hdr->ext_led_mode, hdr->ext_bank_colors, ext_slots);
}

/* Slots whose RAM holds edits the user hasn't saved (marked by the app, SysEx 0x3E: it writes a
 * preset's unsaved edits into its slot before switching to it). A flash save keeps the saved
 * (flash) records for them, so saving one preset never saves another preset's unsaved edits. */
static uint32_t g_draft_bits[DSP_SLOT_MASK_WORDS];

static inline int  draft_get(int slot) { return ps_bit_get(g_draft_bits, slot); }
static inline void draft_set(int slot) {
    if (!draft_get(slot)) dsp_unsaved_edits_begin(slot);
    ps_bit_set(g_draft_bits, slot);
}
static inline void draft_clr(int slot) { ps_bit_clr(g_draft_bits, slot); }

/* The active preset's switch on "Reload saved": its saved sound back, unsaved edits gone. The panel
 * only runs with the cold code there. */
COLD_TEXT static void reload_slot_and_notify(int slot) {
    autosave_discard_live((uint8_t)slot);
    draft_clr(slot);
    if (dsp_select_slot(slot)) {
        dsp_state_t *st = dsp_state();
        if (st->bypass) st->bypass = 0u;
        preset_changed_reports(slot);
        pedal_ui_flash_all(15u);
    }
}

/* Was a CRC-valid v2 OPS2 store or legacy v1 pool saved to flash before? */
COLD_TEXT static int persist_flash_pool_valid(void) {
    if (preset_store_flash_valid()) return 1;
    openrig_persist_hdr_t *h = &g_persist_sec.hdr;
    if (!qspi_ro_read(QSPI_PERSIST_HDR_OFF, (uint8_t *)h, (uint32_t)sizeof(*h))) return 0;
    if (h->magic != PERSIST_HDR_MAGIC ||
        h->version != PERSIST_HDR_VERSION ||
        h->pool_size != QSPI_PERSIST_POOL_LEN) {
        return 0;
    }
    return qspi_crc32((const uint8_t *)h,
                      (uint32_t)offsetof(openrig_persist_hdr_t, hdr_crc32)) == h->hdr_crc32;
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
    if (codec_rx_available() >= (uint32_t)DSP_BLOCK_SIZE) {
        codec_read_48(g_audio_hw_l, g_audio_hw_r);
        dsp_process_hw_block(g_audio_hw_l, g_audio_hw_r, g_audio_dac_l, g_audio_dac_r);
        codec_write_48(g_audio_dac_l, g_audio_dac_r);
        return 1;
    }
    return 0;
}

COLD_TEXT static int audio_hold_drain_blocks(void) {
    int tx_blks = (int)(codec_get_tx_target_frames() / (uint32_t)DSP_BLOCK_SIZE) + 2;
    int min_blks = 2 * (int)DSP_BLK_PER_MS;
    return (tx_blks > min_blks) ? tx_blks : min_blks;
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
    int drain_blks = audio_hold_drain_blocks();
    int extra = 0;
    t0 = board_cycles();
    while (extra < drain_blks && (uint32_t)(board_cycles() - t0) < (12u * 600000u)) {
        if (flash_hold_pump_once()) extra++;
    }
    codec_pause_for_flash();
    if (usb_dev_uac2_available()) usb_uac2_set_hold(1);
    return was_held;
}

COLD_TEXT static void flash_audio_hold_leave(int was_held) {
    codec_resume_after_flash();
    dsp_usb_rings_clear_for_resume();
    int pre = 0;
    uint32_t t0 = board_cycles();
    while (pre < (3 * (int)DSP_BLK_PER_MS) && (uint32_t)(board_cycles() - t0) < (8u * 600000u)) {
        if (flash_hold_pump_once()) pre++;
    }
    if (usb_dev_uac2_available()) usb_uac2_set_hold(0);
    if (!was_held) dsp_set_output_hold(0);
}

/* A capture or IR loaded into the preset that's playing is an edit like a knob (v1.3.72): Save
 * keeps it, and saving anything else keeps the preset's saved capture / IR (pool_keep.h). */
static void mark_live_load_draft(uint8_t slot, int silent) {
    if (!silent && slot == dsp_state()->active_slot) draft_set((int)slot);
}

COLD_TEXT static void persist_sector_fill_tail(openrig_persist_sector_t *sec, uint8_t mc, const midi_fb_t *leg_fb) {
    sec->hdr.midi_map_count = mc;
    sec->hdr.hdr_crc32 = qspi_crc32((const uint8_t *)&sec->hdr,
                                    (uint32_t)offsetof(openrig_persist_hdr_t, hdr_crc32));
    persist_ext_fill(&sec->ext, mc, leg_fb);
    persist_out_fill(&sec->out);
    persist_tmp_fill(&sec->tmp);
    persist_lim_fill(&sec->lim);
    persist_led_fill(&sec->led);
    persist_v16_fill(&sec->v16);
    persist_v16b_fill(&sec->v16b);
    persist_v16c_fill(&sec->v16c);
    persist_amode_fill(&sec->amode);
}

COLD_TEXT static int persist_save_to_flash_locked(void) {
    if (!g_booted_from_flash && !g_install_finalize_write) return 0; /* RAM test: never write flash */
    if (!flash_owner_allows_persist(&g_flash_owner)) return 0;
    int was_held = flash_audio_hold_enter();
    codec_pins_t pins = codec_pins_save();
    int ok = 0;
    if (qspi_ensure_ready() && qspi_is_openrig_installed() == 1) {
        /* CRITICAL SAFETY RULE: only reaches here when g_booted_from_flash != 0 AND "ORBG" magic is confirmed!
         * Writes ONLY to disjoint v2 QSPI region 0x00200000..0x00434FFF; legacy 0x00100000..0x0014FFFF is untouched. */
        ok = preset_store_flush_dirty(g_draft_bits);
        if (g_backup_led_mode != 0u) backup_led_render();
        else board_led_pwm_tick();
        usb_midi_flush_tx(2u);

        if (ok) {
            const dsp_state_t *st = dsp_state();
            openrig_persist_sector_t *sec = &g_persist_sec;
            uint32_t saved_pool_crc = 0u;
            if (qspi_ro_read(PRESET_V2_SETTINGS_OFF, (uint8_t *)&sec->hdr, (uint32_t)sizeof(sec->hdr)) &&
                sec->hdr.magic == PERSIST_HDR_MAGIC) {
                saved_pool_crc = sec->hdr.pool_crc32;
            } else if (qspi_ro_read(QSPI_PERSIST_HDR_OFF, (uint8_t *)&sec->hdr, (uint32_t)sizeof(sec->hdr)) &&
                       sec->hdr.magic == PERSIST_HDR_MAGIC) {
                saved_pool_crc = sec->hdr.pool_crc32;
            }
            memset(sec, 0, sizeof(*sec));
            sec->hdr.magic           = PERSIST_HDR_MAGIC;
            sec->hdr.version         = PERSIST_HDR_VERSION;
            sec->hdr.pool_size       = QSPI_PERSIST_POOL_LEN;
            sec->hdr.pool_crc32      = saved_pool_crc;
            sec->hdr.active_slot     = (st->active_slot < 16u) ? st->active_slot : 0u;
            sec->hdr.stomp_mode      = st->stomp_mode;
            sec->hdr.ab_slot_a       = (st->ab_slot_a < 16u) ? st->ab_slot_a : 0u;
            sec->hdr.ab_slot_b       = (st->ab_slot_b < 16u) ? st->ab_slot_b : 0u;
            sec->hdr.ext_count       = st->ext_count;
            sec->hdr.ext_led_mode    = st->ext_led_mode;
            memcpy(sec->hdr.ext_bank_colors, st->ext_bank_colors, 4u);
            for (int i = 0; i < 16; i++) sec->hdr.ext_slots[i] = st->ext_slots[i] & 0x0Fu;
            sec->hdr.vol_follow_knob = st->vol_follow_knob;
            sec->hdr.hp_boost_cc     = st->hp_boost_cc;
            sec->hdr.input_trim_cc   = st->input_trim_cc;
            sec->hdr.trails_en       = st->trails_en;
            sec->hdr.tuner_hold_en   = st->tuner_hold_en;
            sec->hdr.tuner_mute      = st->tuner_mute;
            persist_hdr_autosave_fill(&sec->hdr);
            midi_fb_t leg_fb[MIDI_MAP_MAX];
            uint8_t mc = persist_mm2_fill_legacy(sec->hdr.midi_map, leg_fb);
            persist_sector_fill_tail(sec, mc, leg_fb);
            if (qspi_write_sector_verified(PRESET_V2_SETTINGS_OFF, (const uint8_t *)sec,
                                           (uint32_t)sizeof(*sec)) == 0) {
                ok = 0;
            }
            if (ok && !persist_mm2_same_on_flash() && !persist_mm2_write_now()) {
                ok = 0;
            }
        }
        /* Per-type memory (v2: 0x00431000..0x00434FFF, full 150-bit draft mask). */
        if (ok && !pt_save_flash_bits(g_draft_bits)) ok = 0;
    }

    codec_pins_restore(pins);
    flash_audio_hold_leave(was_held);
    return ok;
}

COLD_TEXT static int persist_save_to_flash(void) {
    if (!flash_owner_try_acquire(&g_flash_owner, FLASH_PERSIST)) return 0;
    int ok = persist_save_to_flash_locked();
    (void)flash_owner_release(&g_flash_owner, FLASH_PERSIST);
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
    if (!flash_owner_try_acquire(&g_flash_owner, FLASH_PERSIST)) return 3u;
    codec_pins_t pins = codec_pins_save();
    uint8_t res = 2u;
    openrig_persist_sector_t *sec = &g_persist_sec;
    openrig_persist_hdr_t *hdr = &sec->hdr;
    if (qspi_ensure_ready() && qspi_is_openrig_installed() == 1 &&
        ((qspi_ro_read(PRESET_V2_SETTINGS_OFF, (uint8_t *)sec, (uint32_t)sizeof(*sec)) &&
          hdr->magic == PERSIST_HDR_MAGIC && hdr->version == PERSIST_HDR_VERSION &&
          hdr->pool_size == QSPI_PERSIST_POOL_LEN &&
          hdr->hdr_crc32 == qspi_crc32((const uint8_t *)hdr, (uint32_t)offsetof(openrig_persist_hdr_t, hdr_crc32))) ||
         (qspi_ro_read(QSPI_PERSIST_HDR_OFF, (uint8_t *)sec, (uint32_t)sizeof(*sec)) &&
          hdr->magic == PERSIST_HDR_MAGIC && hdr->version == PERSIST_HDR_VERSION &&
          hdr->pool_size == QSPI_PERSIST_POOL_LEN &&
          hdr->hdr_crc32 == qspi_crc32((const uint8_t *)hdr, (uint32_t)offsetof(openrig_persist_hdr_t, hdr_crc32))))) {
        midi_map_entry_t leg_map[MIDI_MAP_MAX];
        midi_fb_t        leg_fb[MIDI_MAP_MAX];
        uint8_t mc = persist_mm2_fill_legacy(leg_map, leg_fb);
        int hdr_same = hdr->stomp_mode == dsp_state()->stomp_mode && persist_hdr_autosave_same(hdr) &&
            hdr->midi_map_count == mc && memcmp(hdr->midi_map, leg_map, (size_t)mc * sizeof(midi_map_entry_t)) == 0 &&
            persist_ext_valid(&sec->ext, mc) &&
            sec->ext.reserved[0] == persist_ext_flags(dsp_state()) &&
            sec->ext.reserved[1] == (uint8_t)(dsp_state()->stomp_lock_mask & 0xFFu) &&
            sec->ext.reserved[2] == (uint8_t)((dsp_state()->stomp_lock_mask >> 8) & 0xFFu) &&
            memcmp(sec->ext.fb, leg_fb, (size_t)mc * sizeof(midi_fb_t)) == 0 && persist_out_same(&sec->out) &&
            persist_tmp_same(&sec->tmp) && persist_lim_same(&sec->lim) && persist_led_same(&sec->led) &&
            persist_v16_same(&sec->v16) && persist_v16b_same(&sec->v16b) && persist_v16c_same(&sec->v16c) &&
            persist_amode_same(&sec->amode);
        int mm2_same = persist_mm2_same_on_flash();
        if (hdr_same && mm2_same) {
            res = 1u;
        } else {
            int was_held = flash_audio_hold_enter();
            int ok = 1;
            if (!hdr_same) {
                hdr->stomp_mode = dsp_state()->stomp_mode;
                persist_hdr_autosave_fill(hdr);
                memcpy(hdr->midi_map, leg_map, sizeof(hdr->midi_map));
                persist_sector_fill_tail(sec, mc, leg_fb);
                ok = qspi_write_sector_verified(PRESET_V2_SETTINGS_OFF, (const uint8_t *)sec, (uint32_t)sizeof(*sec)) != 0;
            }
            if (ok && !mm2_same) {
                ok = persist_mm2_write_now();
            }
            res = ok ? 0u : 3u;
            codec_pins_restore(pins);
            flash_audio_hold_leave(was_held);
            (void)flash_owner_release(&g_flash_owner, FLASH_PERSIST);
            return res;
        }
    }
    codec_pins_restore(pins);
    (void)flash_owner_release(&g_flash_owner, FLASH_PERSIST);
    return res;
}

/* ---- Tempo (v1.3.52, tempo.h) ----
 * Taps come from a mapped MIDI button (a controller on the pedal, or the computer) or OpenRig's Tap
 * button (SysEx 0x4F). The pedal counts them itself, so tap tempo works without the app. */
static tempo_tap_t g_tap;
static midi_clock_t g_midi_clk;
static uint32_t g_clk_prev_cyc, g_clk_rem_cyc, g_clk_us;
static uint8_t  g_clk_inited;
static uint8_t  g_midi_clk_report_dirty;
static uint8_t  g_midi_clk_report_cd;
static uint32_t g_ms_now, g_ms_cyc;     /* free-running ms clock from the cycle counter */
static uint32_t g_bpm_save_tick;
static uint8_t  g_bpm_save_due;
static uint32_t g_ext_flags_save_tick;
static uint8_t  g_ext_flags_save_due;
static uint32_t g_input_pad_sync_tick;
static uint8_t  g_input_pad_sync_due;

COLD_TEXT static void persist_ext_flags_debounce_save(void) {
    g_ext_flags_save_due  = 1u;
    g_ext_flags_save_tick = g_ui_tick + 100u;
}

COLD_TEXT static void persist_ext_flags_request_save(void) {
    if (persist_save_header_settings() == 3u) {
        g_ext_flags_save_due = 1u;
        g_ext_flags_save_tick = g_ui_tick + 50u;
    }
}

/* Wrap-safe monotonic microsecond clock from DWT_CYCCNT (600 MHz). Also pumped at 100 Hz in
 * tempo_tick() so idle gaps never exceed the 7.15 s 32-bit cycle counter period. */
COLD_TEXT static uint32_t midi_clock_now_us(void) {
    uint32_t now = board_cycles();
    if (!g_clk_inited) {
        g_clk_prev_cyc = now;
        g_clk_rem_cyc  = 0u;
        g_clk_us       = 0u;
        g_clk_inited   = 1u;
        return 0u;
    }
    uint32_t d = (uint32_t)(now - g_clk_prev_cyc);
    g_clk_prev_cyc = now;
    uint32_t q = d / 600u;
    g_clk_rem_cyc += d - q * 600u;
    if (g_clk_rem_cyc >= 600u) {
        g_clk_rem_cyc -= 600u;
        q++;
    }
    g_clk_us += q;
    return g_clk_us;
}

/* 24-PPQN external MIDI Clock (0xF8/0xFA/0xFB/0xFC, v1.4.45, #193): updates volatile RAM-only
 * BPM without dirtying flash or preset, and locks Beat One on 0xFA Start. */
COLD_TEXT static void midi_clock_on_rt(uint8_t status) {
    if (status != MIDI_RT_CLOCK && status != MIDI_RT_START &&
        status != MIDI_RT_CONTINUE && status != MIDI_RT_STOP) return;
    uint16_t bpm_x10 = 0u;
    uint8_t beat_one = 0u;
    int bpm_changed = midi_clock_feed(&g_midi_clk, status, midi_clock_now_us(), &bpm_x10, &beat_one);
    if (beat_one) {
        fx_beat_one();
        pedal_ui_flash_all(10u);
    }
    if (bpm_changed) {
        uint16_t was = dsp_state()->bpm_x10;
        dsp_set_bpm(bpm_x10);
        if (was != dsp_state()->bpm_x10) {
            (void)dsp_tempo_apply();
            g_midi_clk_report_dirty = 1u;
        }
    }
}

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
    g_midi_clk.locked   = 0u;
    g_midi_clk.pend_cnt = 0;
    g_saved_bpm_x10 = dsp_state()->bpm_x10;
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
static uint32_t g_spec_next_tick;
#ifdef TONEX_ONE_PLUS
static uint8_t  g_spec_dst = USB_MIDI_DST_USB;
#endif

COLD_TEXT static void spectrum_request(uint8_t blk) {
    if (blk >= FX_NUM_BLOCKS) {
#ifdef TONEX_ONE_PLUS
        if (g_spec_block != SPEC_OFF && g_spec_dst != g_sysex_rx_src) return;
#endif
        g_spec_block = SPEC_OFF;
        spectrum_reset();
        return;
    }
    if (g_spec_block != blk) {
        g_spec_block = SPEC_OFF; /* the audio thread stops writing before the rings restart */
        spectrum_reset();
        g_spec_block = blk;
        g_spec_next_tick = g_ui_tick;
    }
#ifdef TONEX_ONE_PLUS
    g_spec_dst = g_sysex_rx_src;
#endif
    g_spec_until = g_ui_tick + 300u;
}

COLD_TEXT static void spectrum_check_timeout(uint32_t now) {
    if (g_spec_block == SPEC_OFF) return;
#ifdef TONEX_ONE_PLUS
    uint8_t role = (g_spec_dst == USB_MIDI_DST_BLE) ? g_proto_ble.role : g_proto_usb.role;
#else
    uint8_t role = g_proto.role;
#endif
    if ((int32_t)(now - g_spec_until) >= 0 || role != PROTO_ROLE_EDITOR) {
        g_spec_block = SPEC_OFF;
        spectrum_reset();
    }
}

COLD_TEXT static void spectrum_tick(uint32_t now) {
    spectrum_check_timeout(now);
    if (g_spec_block == SPEC_OFF) return;
#ifdef TONEX_ONE_PLUS
    usb_midi_set_tx_dst(g_spec_dst);
#endif
    if ((int32_t)(now - g_spec_next_tick) < 0 || !usb_midi_tx_idle() || !ext_itcm_ready()) {
#ifdef TONEX_ONE_PLUS
        usb_midi_set_tx_dst(USB_MIDI_DST_ALL);
#endif
        return;
    }
    uint8_t msg[6u + 2u * SPEC_BANDS + 1u];
    msg[0] = 0xF0u; msg[1] = 0x7Du; msg[2] = 0x4Eu; msg[3] = 0x32u; msg[4] = 0x7Au;
    msg[5] = g_spec_block;
    if (!spectrum_step(&msg[6], &msg[6u + SPEC_BANDS])) {
#ifdef TONEX_ONE_PLUS
        usb_midi_set_tx_dst(USB_MIDI_DST_ALL);
#endif
        return;
    }
    msg[sizeof msg - 1u] = 0xF7u;
    usb_midi_send_sysex(msg, (int)sizeof msg);
#ifdef TONEX_ONE_PLUS
    usb_midi_set_tx_dst(USB_MIDI_DST_ALL);
#endif
    g_spec_next_tick = now + 4u; /* max 25 fps */
}

/* 100 Hz. Re-derives the synced blocks every tick, so a model change or the SDRAM delays coming up
 * are followed too (it only writes, and only reports, what changed). */
COLD_TEXT static void tempo_tick(void) {
    (void)tempo_clock_ms();
    (void)midi_clock_now_us();
    if (g_midi_clk_report_cd > 0u) g_midi_clk_report_cd--;
    if (dsp_tempo_apply()) {
        g_midi_clk_report_dirty = 0u;
        g_midi_clk_report_cd    = 25u;
        send_fx_state_reply();
    } else if (g_midi_clk_report_dirty && g_midi_clk_report_cd == 0u) {
        g_midi_clk_report_dirty = 0u;
        g_midi_clk_report_cd    = 25u; /* 250 ms = max 4 Hz */
        send_fx_state_reply();
    }
    if (g_bpm_save_due && (int32_t)(g_ui_tick - g_bpm_save_tick) >= 0) {
        if (flash_owner_is_busy(&g_flash_owner)) return;
        uint8_t r = persist_save_header_settings(); /* only firmware started from flash writes */
        if (r != 3u || !g_booted_from_flash) {
            g_bpm_save_due = 0u;
        } else {
            g_bpm_save_tick = g_ui_tick + 100u;
        }
    }
    if (g_input_pad_sync_due && (int32_t)(g_ui_tick - g_input_pad_sync_tick) >= 0) {
        if (dsp_set_input_pad(dsp_state()->input_pad)) {
            g_input_pad_sync_due = 0u;
        } else {
            g_input_pad_sync_tick = g_ui_tick + 50u;
        }
    }
    if (g_ext_flags_save_due && (int32_t)(g_ui_tick - g_ext_flags_save_tick) >= 0) {
        if (flash_owner_is_busy(&g_flash_owner)) return;
        uint8_t r = persist_save_header_settings();
        if (r != 3u || !g_booted_from_flash) {
            g_ext_flags_save_due = 0u;
        } else {
            g_ext_flags_save_tick = g_ui_tick + 50u;
        }
    }
}

COLD_TEXT static void send_flash_chunk_reply(uint32_t offset, uint32_t len) {
    /* Max 512B raw -> 604B SysEx (fits safely inside Windows midir's 1024B WinMM SysEx buffer
     * AND blasts in ONE single g_mid_tx[2048] USB Bulk DMA transfer!) */
    if (len == 0u || len > 512u) len = 512u;
    static uint8_t raw[10 + 512] __attribute__((section(".usbdma"), aligned(4)));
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

    static uint8_t syx[640] __attribute__((section(".usbdma"), aligned(4)));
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

/* FLASH_VCHUNK 0x2F (v1.3.70, #31): one verified 512-byte chunk of the Step 2 backup.
 *   F0 7D 4E 32 2F <status> <pack7: off32 len16 crc32 kind val nweak {idx16 bit ones} x nweak [data]> F7
 * status 0 ok, 1 read error, 3 too many weak bits. kind 0 = data follows, 1 = every byte is `val`
 * (erased or zeroed flash: one byte on the wire). crc32 is over the chunk's bytes either way. The
 * weak bits (sector-relative idx inside this chunk, bit 0xFF = the whole sector read differently
 * during the check pass) are the ones the reads disagreed on; the data holds the voted values.
 * Sent without draining the USB queue after it: the next sector is read while this one goes out. */
COLD_TEXT static void send_flash_vchunk(uint32_t coff, uint32_t clen, int st) {
    enum { RAW_MAX = 13 + FLASH_BK_WEAK_CHUNK * 4 + FLASH_BK_CHUNK, SYX_MAX = 8 + (RAW_MAX * 8 + 6) / 7 };
    typedef char scratch_fits[(RAW_MAX + SYX_MAX <= FLASH_BK_SCRATCH) ? 1 : -1];
    (void)sizeof(scratch_fits);
    uint8_t *raw = flash_bk_scratch();
    uint8_t *syx = raw + RAW_MAX;
    uint32_t rel = coff & 4095u;
    const uint8_t *d = flash_bk_sector() + rel;
    uint8_t status = (st == FLASH_BK_OK) ? 0u : (st == FLASH_BK_UNSTABLE ? 3u : 1u);
    uint32_t n = 13u;
    if (status == 0u) {
        uint32_t crc = qspi_crc32(d, clen);
        uint8_t kind = 1u;
        for (uint32_t i = 1u; i < clen; i++) {
            if (d[i] != d[0]) { kind = 0u; break; }
        }
        const flash_bk_weak_t *w;
        uint32_t nw = flash_bk_weak(&w), cnt = 0u;
        for (uint32_t i = 0u; i < nw && cnt < FLASH_BK_WEAK_CHUNK; i++) {
            int whole = (w[i].bit == FLASH_BK_SECTOR_DIFFERED);
            if (!whole && (w[i].idx < rel || w[i].idx >= rel + clen)) continue;
            raw[n++] = (uint8_t)(w[i].idx & 0xFFu);
            raw[n++] = (uint8_t)(w[i].idx >> 8);
            raw[n++] = w[i].bit;
            raw[n++] = w[i].ones;
            cnt++;
        }
        raw[6] = (uint8_t)crc; raw[7] = (uint8_t)(crc >> 8); raw[8] = (uint8_t)(crc >> 16); raw[9] = (uint8_t)(crc >> 24);
        raw[10] = kind;
        raw[11] = d[0];
        raw[12] = (uint8_t)cnt;
        if (kind == 0u) {
            memcpy(raw + n, d, clen);
            n += clen;
        }
    } else {
        memset(raw + 6, 0, 7);
    }
    raw[0] = (uint8_t)coff; raw[1] = (uint8_t)(coff >> 8); raw[2] = (uint8_t)(coff >> 16); raw[3] = (uint8_t)(coff >> 24);
    raw[4] = (uint8_t)clen; raw[5] = (uint8_t)(clen >> 8);
    int o = 0;
    syx[o++] = 0xF0u; syx[o++] = 0x7Du; syx[o++] = 0x4Eu; syx[o++] = 0x32u;
    syx[o++] = 0x2Fu;
    syx[o++] = status;
    o += pack7_bytes(raw, (int)n, syx + o);
    syx[o++] = 0xF7u;
    (void)usb_midi_wait_room(o, 200u);
    usb_midi_send_sysex(syx, o);
    usb_midi_tx_service();
}

/* Step 2 holds the codec (SAI off, its I2C kept off the shared QSPI pins) from FLASH_RO_PREPARE
 * until FLASH_BACKUP_DONE, or until the editor goes quiet for 3 s (the LED watchdog). */
static uint8_t g_bk_codec_held;

COLD_RODATA static const flash_bk_io_t k_flash_bk_io = { qspi_ro_read_alt, qspi_ro_pause_us, qspi_crc32 };

COLD_TEXT static void backup_release_codec(void) {
    if (g_bk_codec_held) {
        g_bk_codec_held = 0u;
        codec_resume_after_flash();
    }
}

/* ── Public SysEx Controller Protocol v1 (controller_proto.h, docs/sysex-protocol.md) ──────────
 * main.c reads the pedal's state for it and sends; the session, gate and message bytes live in
 * controller_proto.c. All of it runs from SDRAM. */

typedef char gate_knob_map_check[(KNOB_MAP_WIRE == 12u) ? 1 : -1]; /* GATE_KNOB_MAP_WIRE */
typedef char proto_blocks_check[(PROTO_BLOCKS == FX_NUM_BLOCKS && PROTO_SLOTS <= DSP_NUM_SLOTS) ? 1 : -1];
typedef char proto_params_check[(PROTO_PARAM_FIRST == PARAM_FIRST &&
                                 PROTO_PARAM_FIRST + PROTO_PARAM_COUNT - 1u == PARAM_LAST) ? 1 : -1];

/* A firmware install, flash backup or install check is running (ERROR 4 for what would disturb it). */
COLD_TEXT static int proto_busy(void) {
    return flash_owner_is_busy(&g_flash_owner);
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
                               PROTO_FEAT_CHAIN | PROTO_FEAT_SLOTS_150 | PROTO_FEAT_BEAT |
                               PROTO_FEAT_OUT_PHASE_INV | PROTO_FEAT_PEDAL_FS | PROTO_FEAT_SCENES |
                               PROTO_FEAT_OUT_BAL_MONO | PROTO_FEAT_MIDI_MAP_V2 |
                               (looper_ready() ? PROTO_FEAT_LOOPER : 0u));
#ifdef TONEX_PEDAL_IK129
    h.features   |= PROTO_FEAT_USB_DI;
#endif
    h.installed   = g_booted_from_flash;
    uint8_t msg[PROTO_HELLO_REPLY_LEN];
    usb_midi_send_sysex(msg, proto_hello_reply_msg(msg, &h));
}

/* PARAMS 0x77: parameters 14..36 as SET_PARAM takes them (each reads back as the same setting). */
COLD_TEXT static int kill_dry_effective(const dsp_state_t *st) {
    for (int i = 0; i < FX_NUM_BLOCKS; i++) {
        uint8_t blk = st->chain_order[i];
        if (blk >= FX_NUM_BLOCKS) continue;
        if (fx_effective_cat(blk, st->fx[blk].model) == FXCAT_DELAY) {
            uint8_t m = st->fx_ext_p[blk][0];
            if (m == DLY_KILL_DRY_ON)  return 1;
            if (m == DLY_KILL_DRY_OFF) return 0;
            break;
        }
    }
    return (st->fx_tone.flags & FX_TONE_FLAG_KILL_DRY) != 0u;
}

COLD_TEXT static void send_v16_fx_ext_p_live(uint8_t blk, const uint8_t ep[4]) {
    uint8_t full[13] = {
        0xF0u, 0x7Du, 0x4Eu, 0x32u, SYSEX_V16_REP, 0x03u, 0x7Fu, blk & 0x7Fu,
        ep[0] & 0x7Fu, ep[1] & 0x7Fu, ep[2] & 0x7Fu, ep[3] & 0x7Fu, 0xF7u
    };
    usb_midi_send_sysex(full, 13u);
}

COLD_TEXT static void send_v16_fx_out_vol_live(void) {
    uint8_t full[8 + FX_NUM_BLOCKS] = { 0xF0u, 0x7Du, 0x4Eu, 0x32u, SYSEX_V16_REP, 0x02u, 0x7Fu };
    dsp_get_fx_out_vol(-1, &full[7]);
    full[7 + FX_NUM_BLOCKS] = 0xF7u;
    usb_midi_send_sysex(full, sizeof(full));
}

COLD_TEXT static void set_kill_dry_global(dsp_state_t *st, int on) {
    if (on) st->fx_tone.flags |= FX_TONE_FLAG_KILL_DRY;
    else    st->fx_tone.flags &= (uint8_t)~FX_TONE_FLAG_KILL_DRY;
    dsp_set_fx_tone(-1, &st->fx_tone);
    for (int i = 0; i < FX_NUM_BLOCKS; i++) {
        uint8_t blk = st->chain_order[i];
        if (blk >= FX_NUM_BLOCKS) continue;
        if (fx_effective_cat(blk, st->fx[blk].model) == FXCAT_DELAY) {
            uint8_t ep[4];
            dsp_get_fx_ext_p(-1, blk, ep);
            if (ep[0] != DLY_KILL_DRY_INHERIT) {
                ep[0] = DLY_KILL_DRY_INHERIT;
                dsp_set_fx_ext_p(-1, blk, ep);
                send_v16_fx_ext_p_live(blk, ep);
            }
        }
    }
}

COLD_TEXT static int toggle_kill_dry_on_pedal(dsp_state_t *st) {
    int next = !kill_dry_effective(st);
    set_kill_dry_global(st, next);
    autosave_note_edit(st->active_slot);
    send_fx_state_reply();
    send_param_report(PARAM_KILL_DRY, next ? 127u : 0u);
    return next;
}

COLD_TEXT static int save_current_slot_on_pedal(void) {
    dsp_state_t *st = dsp_state();
    if (!g_booted_from_flash || flash_owner_is_busy(&g_flash_owner)) return 0;
    dsp_save_params_to_slot((int)st->active_slot);
    uint32_t prev_draft[DSP_SLOT_MASK_WORDS];
    uint32_t prev_as[DSP_SLOT_MASK_WORDS];
    memcpy(prev_draft, g_draft_bits, sizeof(prev_draft));
    autosave_saved_bits(prev_as);
    draft_clr((int)st->active_slot);
    autosave_note_saved_on_pedal(st->active_slot);
    if (!persist_save_to_flash()) {
        memcpy(g_draft_bits, prev_draft, sizeof(g_draft_bits));
        autosave_set_saved_bits(prev_as);
        return 0;
    }
    return 1;
}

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
    PV(PARAM_AB_SLOT_A)        = st->ab_slot_a & 0x7Fu;
    PV(PARAM_AB_SLOT_B)        = st->ab_slot_b & 0x7Fu;
    PV(PARAM_TRAILS)           = ONOFF(st->trails_en);
    PV(PARAM_TUNER)            = ONOFF(tuner_state()->active);
    PV(PARAM_TUNER_HOLD)       = ONOFF(st->tuner_hold_en);
    PV(PARAM_TUNER_MUTE)       = ONOFF(st->tuner_mute);
    PV(PARAM_FREEZE)           = ONOFF(freeze_trigger_held());
    PV(PARAM_STOMP_HOLD)       = ONOFF(st->stomp_hold_action);
    PV(PARAM_PB_FOCUS)         = st->pb_focus & 0x7Fu;
    PV(PARAM_KILL_DRY)         = ONOFF(kill_dry_effective(st));
    PV(PARAM_OUT_USB)          = out_route_effective(st->route_mode, OUT_USB, st->out_usb_g);
    PV(PARAM_OUT_HP)           = out_route_effective(st->route_mode, OUT_HP, st->out_hp_g);
    PV(PARAM_OUT_USB_OWN)      = ONOFF(out_route_is_own(st->route_mode, OUT_USB));
    PV(PARAM_OUT_HP_OWN)       = ONOFF(out_route_is_own(st->route_mode, OUT_HP));
    PV(PARAM_HP_MIX)           = ONOFF(st->hp_mix_usb);
    PV(PARAM_OUT_LIM_EN)       = ONOFF(st->out_lim_en);
    PV(PARAM_OUT_LIM_CEIL)     = st->out_lim_ceil_cc & 0x7Fu;
    PV(PARAM_PEDAL_LOCK)       = param_pedal_lock_value(st->pedal_lock);
    PV(PARAM_KNOB_PICKUP)      = ONOFF(st->knob_pickup);
    PV(PARAM_INPUT_PAD)        = ONOFF(st->input_pad);
    PV(PARAM_OUT_PHASE)        = ONOFF((st->preset_flags & PRESET_V2_FLAG_PHASE_INV) != 0u);
    PV(PARAM_OUT_BAL_MONO)     = ONOFF(st->out_bal_mono);
    PV(PARAM_OUT_LR_SPLIT)     = ONOFF(st->out_lr_split);
    PV(PARAM_OUT_LEVEL_L)      = st->out_level_l_cc & 0x7Fu;
    PV(PARAM_OUT_LEVEL_R)      = st->out_level_r_cc & 0x7Fu;
#undef PV
#undef ONOFF
    uint8_t msg[PROTO_PARAMS_LEN + 1u];
    int n = proto_params_msg(msg, v);
    if (st->ab_slot_a >= 128u || st->ab_slot_b >= 128u) {
        msg[n - 1] = (uint8_t)(((st->ab_slot_a >> 7) & 1u) | (((st->ab_slot_b >> 7) & 1u) << 1));
        msg[n++] = 0xF7u;
    }
    usb_midi_send_sysex(msg, (uint32_t)n);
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

/* CHAIN 0x4F: chain_order[14], block_lane[14] (0=PRE..3=POST), split_cfg[9]. */
COLD_TEXT static void proto_send_chain(void) {
    const dsp_state_t *st = dsp_state();
    proto_split_t sp;
    sp.enabled    = st->split.enabled;
    sp.split_type = st->split.split_type;
    sp.xover_cc   = st->split.xover_cc;
    sp.level_a    = st->split.level_a;
    sp.level_b    = st->split.level_b;
    sp.pan_a      = st->split.pan_a;
    sp.pan_b      = st->split.pan_b;
    sp.flags      = st->split.flags;
    sp.blend_cc   = st->split.blend_cc;
    uint8_t msg[PROTO_CHAIN_LEN];
    usb_midi_send_sysex(msg, proto_chain_msg(msg, st->active_slot, st->chain_order, st->block_lane, &sp));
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
    if ((ps[a].flags & PROTO_PRESET_FILLED) && (draft_get((int)a) || dsp_live_differs_from_slot(a))) {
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
    PROTO_EACH_TARGET({
        if (g_proto.role == PROTO_ROLE_EDITOR) {
            send_ping_reply();
            send_fx_state_reply();
        } else {
            proto_send_params();
            proto_send_blocks();
        }
    });
}

/* Looper state from the pedal's Looper mode (pedal_ui, 5 per second): the editor's stream. A
 * subscribed controller gets the same from proto_tick, in every footswitch mode. */
COLD_TEXT static void looper_report_editor(void) {
    PROTO_EACH_TARGET({
        if (g_proto.role == PROTO_ROLE_EDITOR) looper_send_state();
    });
}

/* A looper change made through a mapping: to whoever follows the looper. */
COLD_TEXT static void looper_report_change(void) {
    PROTO_EACH_TARGET({
        if (proto_stream_on(&g_proto, PROTO_STREAM_LOOPER)) looper_send_state();
    });
}

/* 100 Hz while a host other than the editor is connected (fw_main): block reports for changes made
 * on the pedal (at once when marked, and a 4 Hz sweep for what settles later, such as a capture
 * finishing loading), and the streams it subscribed to, which end after 5 s without a message. */
COLD_TEXT static void proto_tick_ex(uint32_t now, uint8_t *want_meters) {
    uint8_t streams = proto_streams_live(&g_proto, now);
    if (g_proto.blocks_dirty || (now % 25u) == 0u) proto_report_blocks(1);
    if (streams == 0u || !usb_midi_tx_idle()) return;
    if ((now & 3u) == 0u) {
        if ((streams & PROTO_STREAM_TUNER) && tuner_state()->active) send_tuner_sysex();
        else if (streams & PROTO_STREAM_METERS) {
            if (want_meters) *want_meters = 1u;
#ifndef TONEX_ONE_PLUS
            else send_meters_sysex();
#endif
        }
    } else if ((streams & PROTO_STREAM_LOOPER) && (now % 20u) == 2u && looper_ready()) {
        looper_send_state();
    }
}
#ifndef TONEX_ONE_PLUS
COLD_TEXT static void proto_tick(uint32_t now) {
    proto_tick_ex(now, NULL);
}
#endif

/* PRESETS_PAGE 0x0F: paged slice of all 150 slots. */
COLD_TEXT static void proto_send_presets_page(const uint8_t *p) {
    uint16_t start = (uint16_t)(((uint16_t)(p[1] & 0x7Fu) << 7) | (p[0] & 0x7Fu));
    uint8_t count = p[2] & 0x7Fu;
    if (count < 1u) count = 1u;
    if (count > PROTO_PAGE_MAX) count = (uint8_t)PROTO_PAGE_MAX;
    if (start >= (uint16_t)DSP_NUM_SLOTS) {
        count = 0u;
    } else if ((uint32_t)start + count > (uint32_t)DSP_NUM_SLOTS) {
        count = (uint8_t)((uint32_t)DSP_NUM_SLOTS - start);
    }
    const dsp_state_t *st = dsp_state();
    uint16_t active = (uint16_t)st->active_slot;
    proto_preset_t ps[PROTO_PAGE_MAX];
    for (uint8_t i = 0u; i < count; i++) {
        int s = (int)start + (int)i;
        int filled = dsp_slot_is_valid(s);
        ps[i].flags = filled ? PROTO_PRESET_FILLED : 0u;
        ps[i].name  = filled ? dsp_slot_name(s) : NULL;
        if (filled && s == (int)active && (draft_get(s) || dsp_live_differs_from_slot(s))) {
            ps[i].flags |= PROTO_PRESET_EDITED;
        }
    }
    uint8_t msg[PROTO_PRESETS_PAGE_MAX];
    usb_midi_send_sysex(msg, proto_presets_page_msg(msg, active, (uint16_t)DSP_NUM_SLOTS, start, count, ps));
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
    case PROTO_CMD_PRESETS_PAGE_GET:
        proto_send_presets_page(p);
        return 1;
    case PROTO_CMD_BLOCKS_GET:
        proto_send_blocks();
        return 1;
    case PROTO_CMD_CHAIN_GET:
        proto_send_chain();
        return 1;
    case PROTO_CMD_PRESET_SET_NAME: { /* editor: <slot> <name_len 0..19> <name>, stored in flash */
        uint8_t raw_slot;
        char name[PROTO_NAME_MAX + 1u];
        if (proto_parse_set_name(p, plen, &raw_slot, name) != 0) {
            proto_send_error(cmd, PROTO_ERR_SHORT);
            return 1;
        }
        int slot_i = resolve_slot_arg(raw_slot, 0, 0);
        uint8_t status;
        if (slot_i < 0 || slot_i >= DSP_NUM_SLOTS || !dsp_set_slot_name(slot_i, name)) status = PROTO_NAME_SLOT_EMPTY;
        else if (!g_booted_from_flash) status = PROTO_NAME_NOT_INSTALLED; /* RAM test: until power off */
        else status = persist_save_to_flash() ? PROTO_NAME_STORED : PROTO_NAME_FLASH_FAILED;
        uint8_t ack[PROTO_NAME_ACK_MAX_LEN];
        uint16_t ack_slot = (slot_i >= 0) ? (uint16_t)slot_i : (uint16_t)raw_slot;
        usb_midi_send_sysex(ack, (uint32_t)proto_name_ack_msg_ext(ack, ack_slot, status));
        if (slot_i < (int)PROTO_SLOTS) proto_send_presets();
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
/* Deferred reboot (v1.3.64): keeps USB present and quiet for 350 ms after SDP/RUN/Restore so
 * Windows WinMM can retire the OUT IRP and close MIDI handles before USB detaches. */
static volatile uint8_t g_pending_reboot;  /* 0 = none, 1 = SDP, 2 = Flash */
static uint32_t g_pending_reboot_tick;

static void schedule_reboot(uint8_t mode) {
    if (!g_pending_reboot && flash_owner_schedule_reboot(&g_flash_owner, mode)) {
        g_pending_reboot = mode;
        g_pending_reboot_tick = g_ui_tick;
    }
}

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
    if (!g_booted_from_flash || !qspi_ensure_ready() || qspi_is_openrig_installed() != 1) {
        status = 1u; /* running in RAM-only mode: never write flash */
    } else {
        status = persist_save_to_flash() ? 0u : 2u;
    }
    uint8_t ack[7] = { 0xF0u, 0x7Du, 0x4Eu, 0x32u, 0x4Bu, status, 0xF7u };
    usb_midi_send_sysex(ack, sizeof(ack));
}

COLD_TEXT static void handle_slot_asset_info(int slot_i) {
    uint8_t syx[161];
    int o = 0;
    syx[o++] = 0xF0u; syx[o++] = 0x7Du; syx[o++] = 0x4Eu; syx[o++] = 0x32u;
    syx[o++] = 0x1Eu;
    syx[o++] = (uint8_t)(slot_i & 0x7Fu);
    for (uint8_t kind = 0u; kind < 4u; kind++) {
        uint8_t flags = 0u;
        uint32_t len = 0u;
        float scale = 0.0f;
        char name[24];
        (void)dsp_get_slot_asset_info(slot_i, kind, &flags, &len, &scale, name);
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
    sysex_append_slot_hi(syx, &o, slot_i);
    syx[o++] = 0xF7u;
    usb_midi_send_sysex(syx, (uint32_t)o);
}

COLD_TEXT static void handle_slot_asset_read(const uint8_t *p) {
    int slot_i = resolve_slot_arg(p[0], 0, 0);
    if (slot_i < 0 || slot_i >= DSP_NUM_SLOTS) return;
    uint8_t slot = (uint8_t)(slot_i & 0x7Fu);
    uint8_t kind = p[1] & 0x03u;
    uint32_t off = ((uint32_t)(p[2] & 0x7Fu) << 7) | (uint32_t)(p[3] & 0x7Fu);
    uint32_t len = ((uint32_t)(p[4] & 0x7Fu) << 7) | (uint32_t)(p[5] & 0x7Fu);
    if (len > 256u) len = 256u;
    uint8_t raw[260];
    int ok = dsp_read_slot_asset_chunk(slot_i, kind, off, len, raw);
    uint32_t crc = ok ? qspi_crc32(raw, len) : 0u;
    if (ok) {
        raw[len + 0u] = (uint8_t)(crc & 0xFFu);
        raw[len + 1u] = (uint8_t)((crc >> 8) & 0xFFu);
        raw[len + 2u] = (uint8_t)((crc >> 16) & 0xFFu);
        raw[len + 3u] = (uint8_t)((crc >> 24) & 0xFFu);
    }
    uint8_t syx[332];
    int o = 0;
    syx[o++] = 0xF0u; syx[o++] = 0x7Du; syx[o++] = 0x4Eu; syx[o++] = 0x32u;
    syx[o++] = 0x1Fu;
    uint8_t st_byte = ok ? 0u : 1u;
    if (slot_i >= 128) st_byte |= 0x40u; /* unambiguous slot_hi7 flag */
    syx[o++] = st_byte;
    syx[o++] = slot;
    syx[o++] = kind;
    syx[o++] = (uint8_t)((off >> 7) & 0x7Fu);
    syx[o++] = (uint8_t)(off & 0x7Fu);
    syx[o++] = (uint8_t)((len >> 7) & 0x7Fu);
    syx[o++] = (uint8_t)(len & 0x7Fu);
    if (ok) {
        o += pack7_bytes(raw, (int)(len + 4u), syx + o);
    }
    if (st_byte & 0x40u) syx[o++] = (uint8_t)((slot_i >> 7) & 0x7Fu);
    syx[o++] = 0xF7u;
    usb_midi_send_sysex(syx, (uint32_t)o);
}

/* Switch live DSP block size + codec OSR cleanly under silent output & UAC2 hold.
 * Returns 1 on success (or no-op), 0 if refused (unsupported, busy, or codec re-lock failed). */
COLD_TEXT static int apply_runtime_audio_mode(uint8_t mode, uint8_t want_save, uint8_t *saved_out) {
#ifdef DSP_RUNTIME_AUDIO_MODE
    if (mode > AUDIO_MODE_HIGH_HEADROOM) return 0;
    if ((dsp_audio_mode_supported_mask() & (uint8_t)(1u << mode)) == 0u) return 0;
    if (mode == DSP_AUDIO_MODE) {
        if (want_save && saved_out) *saved_out = persist_save_header_settings();
        return 1;
    }
    if (!cold_code_ready() || !codec_board_confirmed() || flash_owner_is_busy(&g_flash_owner) ||
        g_bk_codec_held || dsp_is_switching()) {
        return 0;
    }
    int was_held = dsp_output_hold_active();
    dsp_set_output_hold(1);
    uint32_t t0 = board_cycles();
    while (!dsp_output_silent() && (uint32_t)(board_cycles() - t0) < (18u * 600000u)) {
        (void)flash_hold_pump_once();
    }
    int drain_blks = audio_hold_drain_blocks();
    int extra = 0;
    t0 = board_cycles();
    while (extra < drain_blks && (uint32_t)(board_cycles() - t0) < (12u * 600000u)) {
        if (flash_hold_pump_once()) extra++;
    }
    if (usb_dev_uac2_available()) usb_uac2_set_hold(1);

    uint8_t prev_mode = (uint8_t)DSP_AUDIO_MODE;
    int was_unmuted = codec_is_unmuted();
    dsp_audio_mode_set_vars(mode);
    dsp_on_audio_mode_change();
    int ok = codec_set_audio_mode(mode);
    if (!ok) {
        dsp_audio_mode_set_vars(prev_mode);
        dsp_on_audio_mode_change();
        if (codec_set_audio_mode(prev_mode) && was_unmuted && !codec_is_unmuted()) {
            codec_unmute();
        }
    }
    if (usb_dev_uac2_available()) usb_uac2_on_audio_mode_change();
    dsp_usb_rings_clear_for_resume();
    g_bg_last_blk = g_audio_blocks;
    int pre = 0;
    t0 = board_cycles();
    while (pre < (3 * (int)DSP_BLK_PER_MS) && (uint32_t)(board_cycles() - t0) < (8u * 600000u)) {
        if (flash_hold_pump_once()) pre++;
    }
    if (ok && want_save && saved_out) {
        *saved_out = persist_save_header_settings();
    }
    if (usb_dev_uac2_available()) usb_uac2_set_hold(0);
    if (!was_held) dsp_set_output_hold(0);
    return ok;
#else
    if (mode != (uint8_t)DSP_AUDIO_MODE) return 0;
    if (want_save && saved_out) *saved_out = persist_save_header_settings();
    return 1;
#endif
}

static uint8_t g_scene_rx_half[SCENE_PART_RAW];
static int16_t g_scene_rx_slot = 0;
static uint8_t g_scene_rx_idx  = 0u;
static uint8_t g_scene_rx_have0 = 0u;

COLD_TEXT static int scene_sysex_hdr(uint8_t *r, uint8_t op) {
    COLD_RODATA static const uint8_t k_hdr[6] = { 0xF0u, 0x7Du, 0x4Eu, 0x32u, SYSEX_V16_REP, 0x0Eu };
    memcpy(r, k_hdr, 6u);
    r[6] = op;
    return 7;
}

COLD_TEXT static void send_v16_scene_selected(const dsp_state_t *st) {
    uint8_t r[10];
    int n = scene_sysex_hdr(r, 0x01u);
    r[n++] = st->active_scene & 0x7Fu;
    r[n++] = scene_count_sanitize(st->scene_count) & 0x7Fu;
    r[n++] = 0xF7u;
    usb_midi_send_sysex(r, n);
}

COLD_TEXT static int select_scene_and_notify(uint8_t idx) {
    if (!dsp_select_scene(idx)) return 0;
    send_v16_scene_selected(dsp_state());
    send_fx_state_reply();
    send_v16_fx_out_vol_live();
    return 1;
}

COLD_TEXT static int select_slot_scene_and_notify(int slot, uint8_t scene, int pedal_slot) {
    dsp_state_t *st = dsp_state();
    if (slot == (int)st->active_slot) {
        uint8_t cnt = (st->scene_count >= 1u && st->scene_count <= SCENE_MAX_COUNT) ? st->scene_count : 1u;
        if (scene >= cnt) scene = (uint8_t)(cnt - 1u);
        return select_scene_and_notify(scene);
    }
    if (!cold_code_ready()) return 0;
    autosave_before_switch(st->active_slot);
    if (!dsp_select_slot_scene(slot, scene)) return 0;
    preset_changed_reports(pedal_slot);
    send_v16_scene_selected(dsp_state());
    pedal_ui_flash_all(12u);
    return 1;
}

COLD_TEXT static void send_v16_scenes_meta(int slot_arg) {
    uint8_t cnt = 1u, act = 0u;
    char names[SCENE_MAX_COUNT][SCENE_NAME_LEN + 1u];
    dsp_get_scenes_meta(slot_arg, &cnt, &act, names);
    uint8_t r[64];
    int n = scene_sysex_hdr(r, 0x00u);
    int slot_lo = (slot_arg < 0) ? 0x7F : (slot_arg & 0x7F);
    r[n++] = (uint8_t)slot_lo;
    r[n++] = cnt & 0x7Fu;
    r[n++] = act & 0x7Fu;
    for (uint8_t i = 0u; i < SCENE_MAX_COUNT; i++) {
        memcpy(&r[n], names[i], SCENE_NAME_LEN);
        n += (int)SCENE_NAME_LEN;
    }
    sysex_append_slot_hi(r, &n, slot_arg);
    r[n++] = 0xF7u;
    usb_midi_send_sysex(r, n);
}

COLD_TEXT static void handle_v16_scenes(const uint8_t *p, int plen) {
    uint8_t err = PROTO_ERR_UNKNOWN;
    if (plen < 3) { err = PROTO_ERR_SHORT; goto fail; }
    uint8_t op = p[1] & 0x7Fu;
    /* Public/controller ops: 0 (META_GET), 1 (SELECT_LIVE), 5 (GET_SCENE_PART), 7 (SELECT_SLOT_SCENE).
     * Editor-only ops: 2 (ADD_DUPLICATE), 3 (DELETE_SCENE), 4 (RENAME_SCENE), 6 (SET_SCENE_PART), 8 (SET_STARTUP_SCENE). */
    if ((op == 2u || op == 3u || op == 4u || op == 6u || op == 8u) && g_proto.role != PROTO_ROLE_EDITOR) {
        err = PROTO_ERR_ROLE;
        goto fail;
    }
    if (op == 1u) {
        uint8_t idx = p[2] & 0x7Fu;
        if (g_proto.role != PROTO_ROLE_EDITOR) {
            select_scene_and_notify(idx);
            return;
        }
        (void)dsp_select_scene(idx);
        send_v16_scene_selected(dsp_state());
        return;
    }
    if (op == 2u || op == 3u) {
        if (op == 2u) (void)dsp_add_scene_duplicate(p[2] & 0x7Fu);
        else (void)dsp_delete_scene(p[2] & 0x7Fu);
        send_v16_scenes_meta(-1);
        if (op == 3u) send_fx_state_reply();
        return;
    }

    int raw_slot = (int)(p[2] & 0x7Fu);
    int slot_arg = (g_ext_slot_override >= 0) ? g_ext_slot_override
                 : ((raw_slot == 0x7F) ? -1 : raw_slot);
    if (slot_arg >= DSP_NUM_SLOTS) goto fail;

    if (op == 0u) {
        send_v16_scenes_meta(slot_arg);
        return;
    }
    if (op == 7u || op == 8u) {
        if (plen < 4) { err = PROTO_ERR_SHORT; goto fail; }
        if (slot_arg < 0) goto fail;
        uint8_t sc = p[3] & 0x7Fu;
        if (sc >= SCENE_MAX_COUNT) goto fail;
        if (op == 7u) {
            (void)select_slot_scene_and_notify(slot_arg, sc, g_proto.role == PROTO_ROLE_EDITOR ? -1 : slot_arg);
        } else {
            (void)dsp_set_startup_scene(slot_arg, sc);
            send_v16_scenes_meta(slot_arg);
        }
        return;
    }
    if (op == 4u) {
        if (plen < (int)(4u + SCENE_NAME_LEN)) { err = PROTO_ERR_SHORT; goto fail; }
        (void)dsp_rename_scene(slot_arg, p[3] & 0x7Fu, (const char *)&p[4], SCENE_NAME_LEN);
        send_v16_scenes_meta(slot_arg);
        return;
    }
    if (op == 5u) {
        if (plen < 5) { err = PROTO_ERR_SHORT; goto fail; }
        uint8_t idx = p[3] & 0x7Fu;
        uint8_t part = p[4] & 1u;
        scene_snap_t snap;
        uint8_t cnt = 1u, act = 0u;
        int ok = dsp_get_scene_snap(slot_arg, idx, &snap, &cnt, &act);
        if (!ok) {
            memset(&snap, 0, sizeof(snap));
            cnt = 1u; act = 0u;
        }
        uint8_t r[184];
        int n = scene_sysex_hdr(r, 0x05u);
        int slot_lo = (slot_arg < 0) ? 0x7F : (slot_arg & 0x7F);
        r[n++] = (uint8_t)slot_lo;
        r[n++] = idx & 0x7Fu;
        r[n++] = part;
        r[n++] = cnt & 0x7Fu;
        r[n++] = act & 0x7Fu;
        const uint8_t *raw = ((const uint8_t *)&snap) + (part ? SCENE_PART_RAW : 0u);
        n += (int)scene_pack_7bit(raw, SCENE_PART_RAW, &r[n]);
        sysex_append_slot_hi(r, &n, slot_arg);
        r[n++] = 0xF7u;
        usb_midi_send_sysex(r, n);
        return;
    }
    if (op == 6u) {
        if (plen < (int)(7u + SCENE_PART_WIRE)) { err = PROTO_ERR_SHORT; goto fail; }
        uint8_t idx  = p[3] & 0x7Fu;
        uint8_t part = p[4] & 1u;
        uint8_t cnt  = p[5] & 0x7Fu;
        uint8_t act  = p[6] & 0x7Fu;
        int ok = 0;
        if (idx < SCENE_MAX_COUNT) {
            if (part == 0u) {
                if (scene_unpack_7bit(&p[7], SCENE_PART_WIRE, g_scene_rx_half, SCENE_PART_RAW)) {
                    g_scene_rx_slot  = (int16_t)slot_arg;
                    g_scene_rx_idx   = idx;
                    g_scene_rx_have0 = 1u;
                    ok = 1;
                }
            } else if (g_scene_rx_have0 && g_scene_rx_slot == (int16_t)slot_arg && g_scene_rx_idx == idx) {
                scene_snap_t snap;
                uint8_t *dst = (uint8_t *)&snap;
                memcpy(dst, g_scene_rx_half, SCENE_PART_RAW);
                if (scene_unpack_7bit(&p[7], SCENE_PART_WIRE, dst + SCENE_PART_RAW, SCENE_PART_RAW)) {
                    ok = dsp_set_scene_snap(slot_arg, idx, &snap, cnt, act);
                }
                g_scene_rx_have0 = 0u;
            }
        }
        uint8_t r[14];
        int n = scene_sysex_hdr(r, 0x06u);
        int slot_lo = (slot_arg < 0) ? 0x7F : (slot_arg & 0x7F);
        r[n++] = (uint8_t)slot_lo;
        r[n++] = idx & 0x7Fu;
        r[n++] = part;
        r[n++] = ok ? 1u : 0u;
        sysex_append_slot_hi(r, &n, slot_arg);
        r[n++] = 0xF7u;
        usb_midi_send_sysex(r, n);
        return;
    }
fail:
    proto_send_error(SYSEX_V16_CMD, err);
}

/* v1.4.44 (#178): 256-entry scoped (Global + Per-Preset) standalone MIDI map (0x6B 0x0F -> 0x53 0x0F).
 *   op 0: clear all -> <0> <cnt_lo7> <cnt_hi7>
 *   op 1: put <type> <ch> <num> <action> <arg0> <arg1> <scope_lo7> <scope_hi7> <fb_flags> <fb_on> <fb_off>
 *         -> <1> <cnt_lo7> <cnt_hi7> <status: 0=ok 1=full>
 *   op 2: query -> <2> <cnt_lo7> <cnt_hi7> <max_lo7> <max_hi7>
 *   op 3: save to flash -> <3> <cnt_lo7> <cnt_hi7> <res>
 *   op 4: read <idx_lo7> <idx_hi7> -> <4> <idx_lo7> <idx_hi7> <cnt_lo7> <cnt_hi7>
 *         [<type> <ch> <num> <action> <arg0> <arg1> <scope_lo7> <scope_hi7> <fb_flags> <fb_on> <fb_off>] */
COLD_TEXT static void midi_map_clear_all(midi_map_ram_t *mm) {
    g_midi_map_count = 0u;
    if (mm) {
        memset(mm->fb, 0, sizeof(mm->fb));
        memset(mm->scope, MM_SCOPE_GLOBAL, sizeof(mm->scope));
    }
    controller_feedback_invalidate();
}

COLD_TEXT static void midi_map_unpack_entry(midi_map_entry_t *e, const uint8_t *b) {
    e->msg_type = b[0] & 0x07u;
    e->channel  = b[1] & 0x7Fu;
    e->number   = b[2] & 0x7Fu;
    e->action   = b[3] & 0x7Fu;
    e->arg0     = b[4] & 0x7Fu;
    e->arg1     = b[5] & 0x7Fu;
}

COLD_TEXT static void handle_v16_midi_map(const uint8_t *p, int plen) {
    uint8_t op = p[1] & 0x7Fu;
    if ((op == 0u || op == 1u || op == 3u) && g_proto.role != PROTO_ROLE_EDITOR) {
        proto_send_error(SYSEX_V16_CMD, PROTO_ERR_ROLE);
        return;
    }
    midi_map_ram_t *mm = midi_map_ram_ensure();
    uint8_t r[28] = { 0xF0u, 0x7Du, 0x4Eu, 0x32u, SYSEX_V16_REP, 0x0Fu, op };
    int n = 7;
    if (op == 0u) {
        midi_map_clear_all(mm);
        r[n++] = 0u; r[n++] = 0u;
    } else if (op == 1u) {
        if (plen < 13) { proto_send_error(SYSEX_V16_CMD, PROTO_ERR_SHORT); return; }
        uint8_t status = 1u;
        if (mm) {
            midi_map_entry_t e;
            midi_map_unpack_entry(&e, p + 2);
            int idx = midi_map_put_scoped(mm->map, mm->scope, &g_midi_map_count, (uint16_t)MIDI_MAP_V2_MAX,
                                          &e, midi_map_scope_decode(p[8], p[9]));
            if (idx >= 0) {
                mm->fb[idx].flags = (uint8_t)(p[10] & (MM_FB_SEND | MM_FB_LEARNED));
                mm->fb[idx].on    = p[11] & 0x7Fu;
                mm->fb[idx].off   = p[12] & 0x7Fu;
                controller_feedback_invalidate();
                status = 0u;
            }
        }
        r[n++] = (uint8_t)(g_midi_map_count & 0x7Fu);
        r[n++] = (uint8_t)((g_midi_map_count >> 7) & 0x7Fu);
        r[n++] = status;
    } else if (op == 2u) {
        r[n++] = (uint8_t)(g_midi_map_count & 0x7Fu);
        r[n++] = (uint8_t)((g_midi_map_count >> 7) & 0x7Fu);
        r[n++] = (uint8_t)(MIDI_MAP_V2_MAX & 0x7Fu);
        r[n++] = (uint8_t)((MIDI_MAP_V2_MAX >> 7) & 0x7Fu);
    } else if (op == 3u) {
        uint8_t res = persist_save_header_settings();
        r[n++] = (uint8_t)(g_midi_map_count & 0x7Fu);
        r[n++] = (uint8_t)((g_midi_map_count >> 7) & 0x7Fu);
        r[n++] = res & 0x7Fu;
    } else if (op == 4u) {
        if (plen < 4) { proto_send_error(SYSEX_V16_CMD, PROTO_ERR_SHORT); return; }
        uint16_t idx = (uint16_t)((p[2] & 0x7Fu) | ((uint16_t)(p[3] & 0x7Fu) << 7));
        r[n++] = (uint8_t)(idx & 0x7Fu);
        r[n++] = (uint8_t)((idx >> 7) & 0x7Fu);
        r[n++] = (uint8_t)(g_midi_map_count & 0x7Fu);
        r[n++] = (uint8_t)((g_midi_map_count >> 7) & 0x7Fu);
        if (mm && idx < g_midi_map_count) {
            const midi_map_entry_t *e = &mm->map[idx];
            uint8_t slo, shi;
            midi_map_scope_encode(mm->scope[idx], &slo, &shi);
            r[n++] = e->msg_type & 0x07u;
            r[n++] = e->channel & 0x7Fu;
            r[n++] = e->number & 0x7Fu;
            r[n++] = e->action & 0x7Fu;
            r[n++] = e->arg0 & 0x7Fu;
            r[n++] = e->arg1 & 0x7Fu;
            r[n++] = slo;
            r[n++] = shi;
            r[n++] = mm->fb[idx].flags & 0x7Fu;
            r[n++] = mm->fb[idx].on & 0x7Fu;
            r[n++] = mm->fb[idx].off & 0x7Fu;
        }
    } else {
        proto_send_error(SYSEX_V16_CMD, PROTO_ERR_UNKNOWN);
        return;
    }
    r[n++] = 0xF7u;
    usb_midi_send_sysex(r, (uint32_t)n);
}

/* v1.6 Multiplexed SysEx Channel (0x6B -> reply 0x53). Runs from SDRAM (COLD_TEXT). */
COLD_TEXT static void handle_v16_sysex(const uint8_t *p, int plen) {
    if (plen < 2) {
        proto_send_error(SYSEX_V16_CMD, PROTO_ERR_SHORT);
        return;
    }
    uint8_t sub = p[0] & 0x7Fu;
    if (sub == 0x0Eu) {
        handle_v16_scenes(p, plen);
        return;
    }
    if (sub == 0x0Fu) {
        handle_v16_midi_map(p, plen);
        return;
    }
    dsp_state_t *st = dsp_state();
    uint8_t r[128];
    int n = 0;
    r[n++] = 0xF0u; r[n++] = 0x7Du; r[n++] = 0x4Eu; r[n++] = 0x32u;
    r[n++] = SYSEX_V16_REP;
    r[n++] = sub;

    if (sub == 0x07u) {
        /* Bulk GET all v1.6 preset extras: <0x07> <slot|0x7F> */
        int raw_slot = (int)(p[1] & 0x7Fu);
        int slot_arg = (g_ext_slot_override >= 0) ? g_ext_slot_override
                     : ((raw_slot == 0x7F) ? -1 : raw_slot);
        int slot_lo = (slot_arg < 0) ? 0x7F : (slot_arg & 0x7F);
        uint16_t flags = dsp_get_preset_flags(slot_arg);
        uint8_t vols[FX_NUM_BLOCKS];
        dsp_get_fx_out_vol(slot_arg, vols);
        r[n++] = (uint8_t)slot_lo;
        r[n++] = (uint8_t)(flags & 0x7Fu);
        r[n++] = (uint8_t)((flags >> 7) & 0x7Fu);
        r[n++] = dsp_get_looper_pos(slot_arg) & 1u;
        for (int i = 0; i < FX_NUM_BLOCKS; i++) r[n++] = vols[i] & 0x7Fu;
        for (int i = 0; i < FX_NUM_BLOCKS; i++) {
            uint8_t ep[4];
            dsp_get_fx_ext_p(slot_arg, (uint8_t)i, ep);
            for (int k = 0; k < 4; k++) r[n++] = ep[k] & 0x7Fu;
        }
        env_trig_cfg_t et;
        dsp_get_env_trig(slot_arg, &et);
        const uint8_t *etb = (const uint8_t *)&et;
        for (uint32_t k = 0u; k < ENV_TRIG_WIRE_LEN; k++) r[n++] = etb[k] & 0x7Fu;
        sysex_append_slot_hi(r, &n, slot_arg);
        r[n++] = 0xF7u;
        usb_midi_send_sysex(r, n);
        return;
    }

    uint8_t op = p[1] & 0x7Fu;
#ifdef TONEX_ONE_PLUS_BLE_CENTRAL
    if (sub == 0x11u) {
        if (g_sysex_rx_src != USB_MIDI_DST_USB || g_proto.role != PROTO_ROLE_EDITOR) {
            proto_send_error(SYSEX_V16_CMD, PROTO_ERR_ROLE);
            return;
        }
        if (op == 0u) {
            r[n++] = 0u;
            uint8_t raw[60];
            int rn = cold_code_ready() ? bt_cybt_get_diag(raw, (int)sizeof(raw)) : 0;
            if (rn > 0) n += pack7_bytes(raw, rn, r + n);
        } else if (op == 1u) {
            r[n++] = 1u;
            r[n++] = (cold_code_ready() && bt_cybt_ctrl_radar_scan()) ? 1u : 0u;
        } else if (op == 2u) {
            if (plen < 3) { proto_send_error(SYSEX_V16_CMD, PROTO_ERR_SHORT); return; }
            uint8_t idx = p[2] & 0x7Fu;
            uint8_t cnt = 0u;
            uint8_t raw[40];
            int rn = cold_code_ready() ? bt_cybt_get_radar(idx, raw, (int)sizeof(raw), &cnt) : 0;
            r[n++] = 2u;
            r[n++] = idx;
            r[n++] = cnt & 0x7Fu;
            if (rn > 0) n += pack7_bytes(raw, rn, r + n);
        } else if (op == 3u) {
            r[n++] = 3u;
            r[n++] = (cold_code_ready() && bt_cybt_ctrl_ping()) ? 1u : 0u;
        } else {
            proto_send_error(SYSEX_V16_CMD, PROTO_ERR_UNKNOWN);
            return;
        }
        r[n++] = 0xF7u;
        usb_midi_send_sysex(r, (uint32_t)n);
        return;
    }
#endif
    if (op != 0u && g_proto.role != PROTO_ROLE_EDITOR) {
        proto_send_error(SYSEX_V16_CMD, PROTO_ERR_ROLE);
        return;
    }

    if (sub == 0x0Du && op == 2u) {
        /* Bulk SET_ALL_EXT_FS (v1.4.45):
         *   F0 7D 4E 32 6B 0D 02 <e0_act> <e0_arg> <e1_act> <e1_arg> F7
         * Updates live g_dsp.ext_fs and every valid slot's ext_fs in SDRAM preset_store
         * without touching any slot's pedal_fs[0..2], scenes, effects, or name. */
        if (plen < (int)(2u + EXT_FS_WIRE_LEN)) {
            proto_send_error(SYSEX_V16_CMD, PROTO_ERR_SHORT);
            return;
        }
        ext_fs_cfg_t efs;
        ext_fs_from_wire(&efs, &p[2]);
        dsp_set_ext_fs(-1, &efs);
        for (int s = 0; s < DSP_NUM_SLOTS; s++) {
            if (preset_store_slot_valid(s)) {
                dsp_set_ext_fs(s, &efs);
            }
        }
        uint8_t wire[EXT_FS_WIRE_LEN];
        ext_fs_to_wire(&efs, wire);
        r[n++] = 0x02u;
        for (uint32_t k = 0u; k < EXT_FS_WIRE_LEN; k++) r[n++] = wire[k] & 0x7Fu;
        r[n++] = 0xF7u;
        usb_midi_send_sysex(r, n);
        return;
    }

    if (sub == 0x05u) {
        /* Global footswitch mode mask & order */
        if (op == 1u) {
            if (plen < 8) { proto_send_error(SYSEX_V16_CMD, PROTO_ERR_SHORT); return; }
            uint8_t ord[5];
            for (int i = 0; i < 5; i++) ord[i] = p[3 + i] & 0x7Fu;
            dsp_set_fs_mode_cfg(p[2] & 0x7Fu, ord);
            if (g_booted_from_flash) (void)persist_save_header_settings();
        }
        r[n++] = fs_mode_mask_sanitize(st->fs_mode_mask);
        uint8_t ord[5];
        fs_mode_order_sanitize(ord, st->fs_mode_order);
        for (int i = 0; i < 5; i++) r[n++] = ord[i];
        r[n++] = 0xF7u;
        usb_midi_send_sysex(r, n);
        return;
    }

    if (sub == 0x06u) {
        /* Global footswitch hold action & arg */
        if (op == 1u) {
            if (plen < 4) { proto_send_error(SYSEX_V16_CMD, PROTO_ERR_SHORT); return; }
            dsp_set_stomp_hold_cfg(p[2] & 0x7Fu, p[3] & 0x7Fu);
            if (g_booted_from_flash) (void)persist_save_header_settings();
        }
        r[n++] = (st->stomp_hold_action <= 7u) ? st->stomp_hold_action : 0u;
        r[n++] = st->stomp_hold_arg & 0x7Fu;
        r[n++] = 0xF7u;
        usb_midi_send_sysex(r, n);
        return;
    }

    if (sub == 0x09u) {
        /* Global footswitch ergonomics options: trigger_mode, active_action, ext_cycle_bank[, ext_ctrl_mode] */
        if (op == 1u) {
            if (plen < 5) { proto_send_error(SYSEX_V16_CMD, PROTO_ERR_SHORT); return; }
            dsp_set_fs_opts_cfg(p[2] & 0x7Fu, p[3] & 0x7Fu, p[4] & 0x7Fu);
            if (plen >= 6) dsp_set_ext_ctrl_mode(p[5] & 0x7Fu);
            if (g_booted_from_flash) persist_ext_flags_request_save();
        }
        r[n++] = fs_trigger_mode_sanitize(st->fs_trigger_mode);
        r[n++] = fs_active_action_sanitize(st->fs_active_action);
        r[n++] = fs_cycle_bank_sanitize(st->ext_cycle_bank);
        r[n++] = fs_ext_jack_mode_sanitize(st->ext_ctrl_mode);
        r[n++] = 0xF7u;
        usb_midi_send_sysex(r, n);
        return;
    }

    if (sub == 0x0Au) {
        /* Global runtime DSP audio mode:
         *   GET: 0x6B 0x0A 0x00
         *   SET: 0x6B 0x0A 0x01 <mode 0=LowLatency|1=HighHeadroom> [save 0|1, default 1]
         *   REP: 0x53 0x0A <mode> <blk> <osr> <tx_lo7> <tx_hi7> <supported_mask> <saved> */
        uint8_t saved = 0x7Fu;
        if (op == 1u) {
            if (plen < 3) { proto_send_error(SYSEX_V16_CMD, PROTO_ERR_SHORT); return; }
            uint8_t want_mode = p[2] & 0x7Fu;
            uint8_t want_save = (plen >= 4) ? (p[3] & 1u) : 1u;
            if (want_mode > AUDIO_MODE_HIGH_HEADROOM ||
                (dsp_audio_mode_supported_mask() & (uint8_t)(1u << want_mode)) == 0u) {
                proto_send_error(SYSEX_V16_CMD, PROTO_ERR_UNKNOWN);
                return;
            }
            if (!apply_runtime_audio_mode(want_mode, want_save, &saved)) {
                proto_send_error(SYSEX_V16_CMD, PROTO_ERR_BUSY);
                return;
            }
        }
        uint32_t tx_tgt = codec_get_tx_target_frames();
        r[n++] = (uint8_t)(DSP_AUDIO_MODE & 0x7Fu);
        r[n++] = (uint8_t)(DSP_BLOCK_SIZE & 0x7Fu);
        r[n++] = (uint8_t)(codec_get_osr() & 0x7Fu);
        r[n++] = (uint8_t)(tx_tgt & 0x7Fu);
        r[n++] = (uint8_t)((tx_tgt >> 7) & 0x7Fu);
        r[n++] = (uint8_t)(dsp_audio_mode_supported_mask() & 0x7Fu);
        r[n++] = saved & 0x7Fu;
        r[n++] = 0xF7u;
        usb_midi_send_sysex(r, n);
        return;
    }

    if (sub == 0x0Cu) {
        /* 200 ms Acoustic IR 6-slot bank (fw v1.4.37):
         *   op 0 GET:          <0x0C> <0> <ac_slot 0..5> -> <0x0C> <0> <ac_slot> <present> [name...]
         *   op 1 UPLOAD_BEGIN: <0x0C> <1> <ac_slot 0..5> [name...] -> <0x0C> <1> <ac_slot> <status>
         *   op 2 UPLOAD_CHUNK: <0x0C> <2> <ac_slot 0..5> <off_hi7> <off_mid7> <off_lo7> <7bit...>
         *   op 3 UPLOAD_COMMIT:<0x0C> <3> <ac_slot 0..5> -> <0x0C> <3> <ac_slot> <status> <saved>
         *   op 4 CLEAR_SLOT:   <0x0C> <4> <ac_slot 0..5> -> <0x0C> <4> <ac_slot> <status> <saved>
         *   op 5 ASSIGN:       <0x0C> <5> <slot_lo7> <ac_slot|0x7F> [silent] -> <0x0C> <5> <slot_lo7> <ac_slot> <status> [slot_hi7] */
        if (op != 0u && g_proto.role != PROTO_ROLE_EDITOR) {
            proto_send_error(SYSEX_V16_CMD, PROTO_ERR_ROLE);
            return;
        }
        if (plen < 3) { proto_send_error(SYSEX_V16_CMD, PROTO_ERR_SHORT); return; }
        r[n++] = op;
        if (op == 0u) {
            uint8_t ac_s = p[2] & 0x7Fu;
            r[n++] = ac_s;
            if (ac_s < CAB_AC200_SLOTS && preset_store_ac200_valid((int)ac_s)) {
                const cab_ac200_slot_t *a = preset_store_ac200((int)ac_s);
                r[n++] = 1u;
                for (int i = 0; i < 23 && a->name[i]; i++) {
                    uint8_t ch = (uint8_t)a->name[i];
                    r[n++] = (ch >= 0x20u && ch <= 0x7Eu) ? ch : (uint8_t)' ';
                }
            } else {
                r[n++] = 0u;
            }
            r[n++] = 0xF7u;
            usb_midi_send_sysex(r, n);
            return;
        }
        if (op == 1u) {
            uint8_t ac_s = p[2] & 0x7Fu;
            uint8_t src = ul_cur_src_cold();
            uint8_t status = 1u;
#ifdef TONEX_ONE_PLUS
            uint32_t ac_bt_gen = g_ul_ac_bt_gen;
#else
            uint32_t ac_bt_gen = 0u;
#endif
            int busy = (g_ul_ac_owner != 0u && g_ul_ac_owner != src &&
                        ul_owner_alive_cold(g_ul_ac_owner, g_ul_ac_last_tick, ac_bt_gen));
            if (!busy && ac_s < CAB_AC200_SLOTS && !flash_owner_is_busy(&g_flash_owner)) {
                const uint32_t need = CAB_AC200_SAMPLES * 2u + 4u;
                if (!g_ul_ac_buf && sdram_ok()) {
                    g_ul_ac_buf = (uint8_t *)sdram_alloc(need);
                }
                if (g_ul_ac_buf) {
                    g_ul_ac_slot      = ac_s;
                    g_ul_ac_written   = 0u;
                    g_ul_ac_corrupt   = 0u;
                    g_ul_ac_owner     = src;
                    g_ul_ac_last_tick = g_ui_tick;
#ifdef TONEX_ONE_PLUS
                    g_ul_ac_bt_gen    = (src == USB_MIDI_DST_BLE) ? bt_cybt_rx_err_gen() : 0u;
#endif
                    int ni = 0;
                    for (int i = 3; i < plen && ni < 23; i++) {
                        uint8_t ch = p[i] & 0x7Fu;
                        if (ch >= 0x20u && ch <= 0x7Eu) g_ul_ac_name[ni++] = (char)ch;
                    }
                    while (ni < 24) g_ul_ac_name[ni++] = '\0';
                    status = 0u;
                    pedal_ui_flash_led(LED_ALT, 12u);
                }
            }
            r[n++] = ac_s;
            r[n++] = status;
            r[n++] = 0xF7u;
            usb_midi_send_sysex(r, n);
            return;
        }
        if (op == 2u) {
            if (plen < 7) return;
            uint8_t src = ul_cur_src_cold();
            uint8_t ac_s = p[2] & 0x7Fu;
            if (g_ul_ac_owner != src) return; /* foreign transport: drop without poisoning active owner */
            if (!g_ul_ac_buf || ac_s != g_ul_ac_slot || g_ul_ac_corrupt) {
                g_ul_ac_corrupt = 1u;
                return;
            }
#ifdef TONEX_ONE_PLUS
            if (src == USB_MIDI_DST_BLE && bt_cybt_rx_err_gen() != g_ul_ac_bt_gen) {
                g_ul_ac_corrupt = 1u;
                return;
            }
#endif
            uint32_t off = ((uint32_t)(p[3] & 0x7Fu) << 14)
                         | ((uint32_t)(p[4] & 0x7Fu) << 7)
                         | (uint32_t)(p[5] & 0x7Fu);
            const uint32_t cap = CAB_AC200_SAMPLES * 2u + 4u;
            if (off != g_ul_ac_written) {
                g_ul_ac_corrupt = 1u;
                return;
            }
            int i = 6;
            while (i < plen) {
                uint8_t msbs = p[i++];
                for (int k = 0; k < 7 && i < plen; k++) {
                    uint8_t b = (uint8_t)((p[i++] & 0x7Fu) | (((msbs >> k) & 1u) << 7));
                    if (off < cap) {
                        g_ul_ac_buf[off++] = b;
                    } else {
                        g_ul_ac_corrupt = 1u;
                        return;
                    }
                }
            }
            g_ul_ac_written = off;
            g_ul_ac_last_tick = g_ui_tick;
            pedal_ui_flash_led(LED_MID, 6u);
            return;
        }
        if (op == 3u || op == 4u) {
            uint8_t ac_s = p[2] & 0x7Fu;
            uint8_t src = ul_cur_src_cold();
            int ok = 0;
            int saved = 0;
            int do_op = (ac_s < CAB_AC200_SLOTS);
            float scale = 1.0f / 32768.0f;
            if (op == 3u) {
                const uint32_t want = CAB_AC200_SAMPLES * 2u + 4u;
                do_op = (do_op && g_ul_ac_owner == src && g_ul_ac_buf && !g_ul_ac_corrupt &&
                         ac_s == g_ul_ac_slot && g_ul_ac_written == want);
#ifdef TONEX_ONE_PLUS
                if (do_op && src == USB_MIDI_DST_BLE && bt_cybt_rx_err_gen() != g_ul_ac_bt_gen) do_op = 0;
#endif
                if (do_op) memcpy(&scale, g_ul_ac_buf, 4u);
            }
            if (do_op) {
                int held_flash = 0;
                int was_held = 0;
                codec_pins_t pins;
                if (g_booted_from_flash) {
                    if (!flash_owner_try_acquire(&g_flash_owner, FLASH_PERSIST)) do_op = 0;
                    else {
                        held_flash = 1;
                        was_held = flash_audio_hold_enter();
                        pins = codec_pins_save();
                        (void)qspi_ensure_ready();
                    }
                }
                if (do_op) {
                    ok = (op == 3u)
                        ? dsp_store_ac200_slot((int)ac_s, (const int16_t *)(g_ul_ac_buf + 4u), scale, g_ul_ac_name, &saved)
                        : dsp_clear_ac200_slot((int)ac_s, &saved);
                }
                if (held_flash) {
                    codec_pins_restore(pins);
                    flash_audio_hold_leave(was_held);
                    (void)flash_owner_release(&g_flash_owner, FLASH_PERSIST);
                }
            }
            if (op == 3u && g_ul_ac_owner == src) {
                g_ul_ac_owner   = 0u;
                g_ul_ac_written = 0u;
                g_ul_ac_corrupt = 0u;
            }
            if (ok) pedal_ui_flash_all(12u);
            r[n++] = ac_s;
            r[n++] = (uint8_t)(ok ? 0u : 1u);
            r[n++] = (uint8_t)(saved ? 1u : 0u);
            r[n++] = 0xF7u;
            usb_midi_send_sysex(r, n);
            return;
        }
        if (op == 5u) {
            if (plen < 4) { proto_send_error(SYSEX_V16_CMD, PROTO_ERR_SHORT); return; }
            int raw_slot = (int)(p[2] & 0x7Fu);
            int slot_i = (g_ext_slot_override >= 0) ? g_ext_slot_override : raw_slot;
            uint8_t ac_raw = p[3] & 0x7Fu;
            int ac_s = (ac_raw == 0x7Fu) ? -1 : (int)ac_raw;
            int silent = (plen >= 5 && (p[4] & 1u)) ? 1 : 0;
            int ok = 0;
            if (slot_i >= 0 && slot_i < DSP_NUM_SLOTS) {
                int was_draft = draft_get(slot_i);
                mark_live_load_draft((uint8_t)slot_i, silent);
                ok = dsp_assign_ac200_to_slot(slot_i, ac_s, silent);
                if (!ok && !was_draft) draft_clr(slot_i);
            }
            r[n++] = (uint8_t)(slot_i >= 0 ? (slot_i & 0x7Fu) : 0u);
            r[n++] = ac_raw;
            r[n++] = (uint8_t)(ok ? 0u : 1u);
            sysex_append_slot_hi(r, &n, slot_i);
            r[n++] = 0xF7u;
            usb_midi_send_sysex(r, n);
            return;
        }
        proto_send_error(SYSEX_V16_CMD, PROTO_ERR_UNKNOWN);
        return;
    }

    if (plen < 3) { proto_send_error(SYSEX_V16_CMD, PROTO_ERR_SHORT); return; }
    int raw_slot = (int)(p[2] & 0x7Fu);
    int slot_arg = (g_ext_slot_override >= 0) ? g_ext_slot_override
                 : ((raw_slot == 0x7F) ? -1 : raw_slot);
    int slot_lo = (slot_arg < 0) ? 0x7F : (slot_arg & 0x7F);
    r[n++] = (uint8_t)slot_lo;

    if (sub == 0x01u) {
        /* preset_v2_flags */
        if (op == 1u) {
            if (plen < 5) { proto_send_error(SYSEX_V16_CMD, PROTO_ERR_SHORT); return; }
            uint16_t flags = (uint16_t)((p[3] & 0x7Fu) | ((uint16_t)(p[4] & 0x7Fu) << 7));
            dsp_set_preset_flags(slot_arg, flags);
        }
        uint16_t flags = dsp_get_preset_flags(slot_arg);
        r[n++] = (uint8_t)(flags & 0x7Fu);
        r[n++] = (uint8_t)((flags >> 7) & 0x7Fu);
    } else if (sub == 0x02u) {
        /* fx_out_vol (#93) */
        if (op == 1u) {
            if (plen < 5) { proto_send_error(SYSEX_V16_CMD, PROTO_ERR_SHORT); return; }
            uint8_t blk = p[3] & 0x7Fu;
            if (blk == 0x7Fu && plen >= (4 + FX_NUM_BLOCKS)) {
                for (int i = 0; i < FX_NUM_BLOCKS; i++) dsp_set_fx_out_vol(slot_arg, i, p[4 + i] & 0x7Fu);
            } else {
                dsp_set_fx_out_vol(slot_arg, (int)blk, p[4] & 0x7Fu);
            }
        }
        uint8_t vols[FX_NUM_BLOCKS];
        dsp_get_fx_out_vol(slot_arg, vols);
        for (int i = 0; i < FX_NUM_BLOCKS; i++) r[n++] = vols[i] & 0x7Fu;
    } else if (sub == 0x03u) {
        /* fx_ext_p (#64/#77/future) */
        if (plen < 4) { proto_send_error(SYSEX_V16_CMD, PROTO_ERR_SHORT); return; }
        uint8_t blk = p[3] & 0x7Fu;
        if (blk >= FX_NUM_BLOCKS) blk = 0u;
        if (op == 1u) {
            if (plen < 8) { proto_send_error(SYSEX_V16_CMD, PROTO_ERR_SHORT); return; }
            uint8_t ep[4] = { p[4] & 0x7Fu, p[5] & 0x7Fu, p[6] & 0x7Fu, p[7] & 0x7Fu };
            dsp_set_fx_ext_p(slot_arg, blk, ep);
        }
        uint8_t ep[4];
        dsp_get_fx_ext_p(slot_arg, blk, ep);
        r[n++] = blk;
        for (int k = 0; k < 4; k++) r[n++] = ep[k] & 0x7Fu;
    } else if (sub == 0x04u) {
        /* looper_pos (Usability #3) */
        if (op == 1u) {
            if (plen < 4) { proto_send_error(SYSEX_V16_CMD, PROTO_ERR_SHORT); return; }
            dsp_set_looper_pos(slot_arg, p[3] & 1u);
        }
        r[n++] = dsp_get_looper_pos(slot_arg) & 1u;
    } else if (sub == 0x08u) {
        /* env_trig (v1.4.4): <0x08> <op> <slot_lo7> [11B env_trig_cfg_t] */
        if (op == 1u) {
            if (plen < (int)(3u + ENV_TRIG_WIRE_LEN)) { proto_send_error(SYSEX_V16_CMD, PROTO_ERR_SHORT); return; }
            env_trig_cfg_t et;
            uint8_t *etb = (uint8_t *)&et;
            for (uint32_t k = 0u; k < ENV_TRIG_WIRE_LEN; k++) etb[k] = p[3u + k] & 0x7Fu;
            dsp_set_env_trig(slot_arg, &et);
        }
        env_trig_cfg_t et;
        dsp_get_env_trig(slot_arg, &et);
        const uint8_t *etb = (const uint8_t *)&et;
        for (uint32_t k = 0u; k < ENV_TRIG_WIRE_LEN; k++) r[n++] = etb[k] & 0x7Fu;
    } else if (sub == 0x0Bu) {
        /* ext_ctrl (#183): <0x0B> <op> <slot_lo7> [<block> <pidx>] */
        if (op == 1u) {
            if (plen < 5) { proto_send_error(SYSEX_V16_CMD, PROTO_ERR_SHORT); return; }
            knob_target_t t = { p[3] & 0x7Fu, p[4] & 0x7Fu };
            dsp_set_ext_ctrl_target(slot_arg, t);
        }
        uint8_t ec[2];
        dsp_get_ext_ctrl(slot_arg, ec);
        r[n++] = ec[0] & 0x7Fu;
        r[n++] = ec[1] & 0x7Fu;
    } else if (sub == 0x0Du) {
        /* pedal_fs (v1.4.39+, ext_fs v1.4.41+):
         *   <0x0D> <op> <slot_lo7> [<actA> <argA> <actB> <argB> <actC> <argC> [<actE1> <argE1> <actE2> <argE2>]] */
        if (op == 1u) {
            if (plen < (int)(3u + PEDAL_FS_WIRE_LEN)) { proto_send_error(SYSEX_V16_CMD, PROTO_ERR_SHORT); return; }
            pedal_fs_cfg_t pfs;
            pedal_fs_from_wire(&pfs, &p[3]);
            dsp_set_pedal_fs(slot_arg, &pfs);
            if (plen >= (int)(3u + PEDAL_FS_WIRE_V2)) {
                ext_fs_cfg_t efs;
                ext_fs_from_wire(&efs, &p[3u + PEDAL_FS_WIRE_LEN]);
                dsp_set_ext_fs(slot_arg, &efs);
            }
        }
        pedal_fs_cfg_t pfs;
        ext_fs_cfg_t efs;
        uint8_t wire[PEDAL_FS_WIRE_V2];
        dsp_get_pedal_fs(slot_arg, &pfs);
        dsp_get_ext_fs(slot_arg, &efs);
        pedal_fs_to_wire(&pfs, wire);
        ext_fs_to_wire(&efs, &wire[PEDAL_FS_WIRE_LEN]);
        for (uint32_t k = 0u; k < PEDAL_FS_WIRE_V2; k++) r[n++] = wire[k] & 0x7Fu;
    } else {
        proto_send_error(SYSEX_V16_CMD, PROTO_ERR_UNKNOWN);
        return;
    }

    sysex_append_slot_hi(r, &n, slot_arg);
    r[n++] = 0xF7u;
    usb_midi_send_sysex(r, n);
}

COLD_TEXT static uint8_t ul_cur_src_cold(void) {
#ifdef TONEX_ONE_PLUS
    return g_sysex_rx_src;
#else
    return USB_MIDI_DST_USB;
#endif
}

COLD_TEXT static int ul_owner_alive_cold(uint8_t owner, uint32_t last_tick, uint32_t bt_gen) {
    (void)bt_gen;
    if (owner == 0u) return 0;
    if ((uint32_t)(g_ui_tick - last_tick) >= 500u) return 0;
    if (owner == USB_MIDI_DST_USB) return usb_dev_stats()->configured ? 1 : 0;
#ifdef TONEX_ONE_PLUS
    if (owner == USB_MIDI_DST_BLE) {
        return (bt_cybt_connected() && bt_cybt_rx_err_gen() == bt_gen) ? 1 : 0;
    }
#endif
    return 0;
}

COLD_TEXT static int ul_begin_cold(uint8_t cmd, uint8_t kind, int slot_i, uint8_t unit,
                                   uint32_t clear_len, const uint8_t *name_p, int name_len) {
    uint8_t src = ul_cur_src_cold();
#ifdef TONEX_ONE_PLUS
    uint32_t bt_gen = g_ul_bt_err_gen;
#else
    uint32_t bt_gen = 0u;
#endif
    if (g_ul_owner != 0u && g_ul_owner != src && ul_owner_alive_cold(g_ul_owner, g_ul_last_tick, bt_gen)) {
        proto_send_error(cmd, PROTO_ERR_BUSY);
        return 0;
    }
    g_ul_owner = src;
    g_ul_kind = kind;
    g_ul_corrupt = 0u;
    g_ul_slot = (uint8_t)slot_i;
    g_ul_nam_unit = unit;
    g_ul_bytes_written = 0u;
    g_ul_last_tick = g_ui_tick;
#ifdef TONEX_ONE_PLUS
    g_ul_bt_err_gen = (src == USB_MIDI_DST_BLE) ? bt_cybt_rx_err_gen() : 0u;
#endif
    memset(g_ul_raw, 0, clear_len);
    int ni = 0;
    for (int i = 0; i < name_len && ni < 23; i++) {
        g_ul_name[ni++] = (char)(name_p[i] & 0x7Fu);
    }
    g_ul_name[ni] = '\0';
    return 1;
}

COLD_TEXT static void handle_sysex_cmd(uint8_t cmd, const uint8_t *p, int plen) {
#ifdef TONEX_ONE_PLUS
    /* Block raw QSPI flash, reboot-to-SDP/RUN, USB audio mode switch, and raw codec/GPIO bench
     * commands over BLE; those remain USB-C only. */
    if (g_sysex_rx_src == USB_MIDI_DST_BLE &&
        (cmd == 0x03u || cmd == 0x04u || cmd == 0x05u ||
         cmd == 0x2Eu || cmd == 0x2Fu ||
         (cmd >= 0x40u && cmd <= 0x49u) ||
         cmd == 0x51u || cmd == 0x7Fu)) {
        proto_send_error(cmd, PROTO_ERR_ROLE);
        return;
    }
#endif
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
        uint32_t errs = (sdram_ok() && cold_code_ready()) ? sdram_march(off, len) : 0xFFFFFFFFu;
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
        out[k++] = (uint8_t)(codec_board_confirmed() ? 1u : 0u); /* v1.3.74: on its own pedal, flash writes allowed */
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
        int slot_i = resolve_slot_arg(p[0], 0, 0);
        if (slot_i < 0 || slot_i >= DSP_NUM_SLOTS) return;
        if (!ul_begin_cold(cmd, UL_KIND_NAM, slot_i, 0u, sizeof(g_ul_raw), &p[1], plen - 1)) return;
        uint8_t ack[9] = { 0xF0, 0x7D, 0x4E, 0x32, 0x50, (uint8_t)(slot_i & 0x7Fu), 0x00 };
        int an = 7;
        sysex_append_slot_hi(ack, &an, slot_i);
        ack[an++] = 0xF7;
        usb_midi_send_sysex(ack, (uint32_t)an);
        pedal_ui_flash_led(LED_ALT, 15u);
    } else if (cmd == 0x13u && plen >= 2) { /* UPLOAD_BEGIN_NAM: <slot> <nam_unit 0|1> [name...] */
        int slot_i = resolve_slot_arg(p[0], 0, 0);
        if (slot_i < 0 || slot_i >= DSP_NUM_SLOTS) return;
        if (!ul_begin_cold(cmd, UL_KIND_NAM, slot_i, p[1] & 1u, sizeof(g_ul_raw), &p[2], plen - 2)) return;
        uint8_t ack[9] = { 0xF0, 0x7D, 0x4E, 0x32, 0x50, (uint8_t)(slot_i & 0x7Fu), g_ul_nam_unit };
        int an = 7;
        sysex_append_slot_hi(ack, &an, slot_i);
        ack[an++] = 0xF7;
        usb_midi_send_sysex(ack, (uint32_t)an);
        pedal_ui_flash_led(LED_ALT, 15u);
    } else if (cmd == 0x14u && plen >= 1) { /* CLEAR_NAM2: <slot> */
        int slot_i = resolve_slot_arg(p[0], 0, 0);
        if (slot_i < 0 || slot_i >= DSP_NUM_SLOTS) return;
        mark_live_load_draft((uint8_t)slot_i, 0);
        dsp_clear_nam2(slot_i);
        uint8_t ack[9] = { 0xF0, 0x7D, 0x4E, 0x32, 0x54, (uint8_t)(slot_i & 0x7Fu), 0x00 };
        int an = 7;
        sysex_append_slot_hi(ack, &an, slot_i);
        ack[an++] = 0xF7;
        usb_midi_send_sysex(ack, (uint32_t)an);
    } else if (cmd == 0x15u && plen >= 2) { /* UPLOAD_BEGIN_IR: <slot> <cab_unit 0|1 | 2 = long> [name...] */
        int slot_i = resolve_slot_arg(p[0], 0, 0);
        if (slot_i < 0 || slot_i >= DSP_NUM_SLOTS) return;
        uint8_t is_long = (p[1] & 2u) ? 1u : 0u;
        uint8_t kind = is_long ? UL_KIND_IR_LONG : UL_KIND_IR_SHORT;
        uint32_t clen = (is_long ? CAB_LONG_SAMPLES : CAB_IR_SAMPLES) * 2u + 4u;
        if (!ul_begin_cold(cmd, kind, slot_i, p[1] & 1u, clen, &p[2], plen - 2)) return;
        uint8_t ack[9] = { 0xF0, 0x7D, 0x4E, 0x32, 0x55, (uint8_t)(slot_i & 0x7Fu), g_ul_nam_unit };
        int an = 7;
        sysex_append_slot_hi(ack, &an, slot_i);
        ack[an++] = 0xF7;
        usb_midi_send_sysex(ack, (uint32_t)an);
        pedal_ui_flash_led(LED_ALT, 15u);
    } else if (cmd == 0x16u && plen >= 2) { /* UPLOAD_COMMIT_IR: <slot | (silent?0x40:0)> <cab_unit 0|1 | 2 = long> */
        uint8_t src    = ul_cur_src_cold();
        int slot_i     = resolve_slot_arg(p[0], 0, 1);
        uint8_t silent = (p[0] & 0x40u) ? 1u : 0u;
        uint8_t is_long = (p[1] & 2u) ? 1u : 0u;
        uint8_t unit   = is_long ? 0u : (p[1] & 1u);
        uint8_t want_kind = is_long ? UL_KIND_IR_LONG : UL_KIND_IR_SHORT;
        uint32_t want_len = (is_long ? CAB_LONG_SAMPLES : CAB_IR_SAMPLES) * 2u + 4u;
        int ok = 0;
        int tx_valid = (g_ul_owner == src && g_ul_kind == want_kind && !g_ul_corrupt &&
                        slot_i == (int)g_ul_slot && (is_long || g_ul_nam_unit == unit) &&
                        g_ul_bytes_written >= want_len);
#ifdef TONEX_ONE_PLUS
        if (tx_valid && src == USB_MIDI_DST_BLE && bt_cybt_rx_err_gen() != g_ul_bt_err_gen) {
            tx_valid = 0;
        }
#endif
        if (tx_valid && slot_i >= 0 && slot_i < DSP_NUM_SLOTS) {
            int was_draft = draft_get(slot_i);
            mark_live_load_draft((uint8_t)slot_i, (int)silent);
            float scale = 1.0f / 32768.0f;
            memcpy(&scale, g_ul_raw, 4u);
            if (is_long) {
                /* Long (2048-sample) IR: always CAB 1 (v1.2.11+) */
                ok = dsp_load_ir_long_ex(slot_i, (const int16_t *)(g_ul_raw + 4u), scale, g_ul_name, (int)silent) != 0;
            } else {
                const int16_t *pcm = (const int16_t *)(g_ul_raw + 4u);
                ok = dsp_load_ir_unit_ex(slot_i, (int)unit, pcm, scale, g_ul_name, (int)silent) != 0;
            }
            if (!ok && !was_draft) draft_clr(slot_i);
        }
        if (g_ul_owner == src) {
            g_ul_owner = 0u;
            g_ul_kind = UL_KIND_NONE;
            g_ul_corrupt = 0u;
        }
        uint8_t ack[10] = { 0xF0, 0x7D, 0x4E, 0x32, 0x56, (uint8_t)(slot_i >= 0 ? (slot_i & 0x7Fu) : 0u), unit, (uint8_t)(ok ? 0 : 1) };
        int an = 8;
        sysex_append_slot_hi(ack, &an, slot_i);
        ack[an++] = 0xF7;
        usb_midi_send_sysex(ack, (uint32_t)an);
        if (ok && !silent) {
            pedal_ui_flash_all(12u);
        }
    } else if (cmd == 0x17u && plen >= 2) { /* CLEAR_IR: <slot> <cab_unit 0|1> */
        int slot_i   = resolve_slot_arg(p[0], 0, 0);
        uint8_t unit = p[1] & 1u;
        if (slot_i >= 0 && slot_i < DSP_NUM_SLOTS) {
            dsp_clear_ir_unit(slot_i, (int)unit);
            mark_live_load_draft((uint8_t)slot_i, 0);
        }
        uint8_t ack[9] = { 0xF0, 0x7D, 0x4E, 0x32, 0x57, (uint8_t)(slot_i >= 0 ? (slot_i & 0x7Fu) : 0u), unit };
        int an = 7;
        sysex_append_slot_hi(ack, &an, slot_i);
        ack[an++] = 0xF7;
        usb_midi_send_sysex(ack, (uint32_t)an);
    } else if (cmd == 0x11u && plen >= 4) { /* UPLOAD_CHUNK: <slot> <off_hi7> <off_lo7> <7-bit groups...> */
        uint8_t src = ul_cur_src_cold();
        if (g_ul_owner != src || g_ul_kind == UL_KIND_NONE) return;
        int slot_i = resolve_slot_arg(p[0], 0, 0);
        if (slot_i != (int)g_ul_slot || g_ul_corrupt) {
            g_ul_corrupt = 1u;
            return;
        }
#ifdef TONEX_ONE_PLUS
        if (src == USB_MIDI_DST_BLE && bt_cybt_rx_err_gen() != g_ul_bt_err_gen) {
            g_ul_corrupt = 1u;
            return;
        }
#endif
        uint32_t off = ((uint32_t)(p[1] & 0x7Fu) << 7) | (uint32_t)(p[2] & 0x7Fu);
        if (off != g_ul_bytes_written) {
            g_ul_corrupt = 1u;
            return;
        }
        int i = 3;
        while (i < plen) {
            uint8_t msbs = p[i++];
            for (int k = 0; k < 7 && i < plen; k++) {
                uint8_t b = (uint8_t)((p[i++] & 0x7Fu) | (((msbs >> k) & 1u) << 7));
                if (off < sizeof(g_ul_raw)) {
                    g_ul_raw[off++] = b;
                } else {
                    g_ul_corrupt = 1u;
                    return;
                }
            }
        }
        g_ul_bytes_written = off;
        g_ul_last_tick = g_ui_tick;
        pedal_ui_flash_led(LED_MID, 6u);
    } else if (cmd == 0x12u && plen >= 1) {
        /* UPLOAD_COMMIT: <slot | (silent?0x40:0)>
         *   NAM1: [gain bass mid treb vol color [block_level]]  (v1.3.18+: optional level CC)
         *   NAM2: [block_level]                                 (v1.3.18+: optional; older apps send none)
         * Optional Block Level is stored with the capture so Auto-Match survives slot reload (#14). */
        uint8_t src    = ul_cur_src_cold();
        int slot_i     = resolve_slot_arg(p[0], 0, 1);
        uint8_t silent = (p[0] & 0x40u) ? 1u : 0u;
        uint8_t slot   = (slot_i >= 0) ? (uint8_t)slot_i : 0u;
        int ok = 0;
        int tx_valid = (g_ul_owner == src && g_ul_kind == UL_KIND_NAM && !g_ul_corrupt &&
                        slot_i == (int)g_ul_slot && g_ul_bytes_written >= sizeof(g_ul_raw));
#ifdef TONEX_ONE_PLUS
        if (tx_valid && src == USB_MIDI_DST_BLE && bt_cybt_rx_err_gen() != g_ul_bt_err_gen) {
            tx_valid = 0;
        }
#endif
        if (tx_valid && slot_i >= 0 && slot_i < DSP_NUM_SLOTS) {
            int was_draft = draft_get((int)slot);
            mark_live_load_draft(slot, (int)silent);
            int res = dsp_load_raw_weights_unit_ex(slot, (int)g_ul_nam_unit, (const float *)g_ul_raw,
                                                   DSP_A2LITE_WEIGHTS, g_ul_name, (int)silent);
            ok = (res != 0);
            if (ok) {
                dsp_state_t *st = dsp_state();
                if (!silent) {
                    int keep_live = (slot == st->active_slot);
                    if (keep_live) {
                        if (g_ul_nam_unit == 0u) {
                            st->fx[FX_NAM1].enabled = 1u;
                            if (plen >= 8) {
                                st->fx[FX_NAM1].p[1] = p[7] & 0x7Fu; /* Block Level after Auto-Match */
                            }
                        } else if (g_ul_nam_unit == 1u) {
                            st->fx[FX_NAM2].enabled = 1u;
                            if (plen >= 2) st->fx[FX_NAM2].p[1] = p[1] & 0x7Fu;
                        }
                        (void)dsp_reload_live_nam_unit((int)g_ul_nam_unit);
                    } else {
                        dsp_select_slot(slot);
                        if (g_ul_nam_unit == 0u) {
                            st->fx[FX_NAM1].enabled = 1u;
                            if (plen >= 7) {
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
                            dsp_save_params_to_slot(slot);
                        } else if (g_ul_nam_unit == 1u) {
                            st->fx[FX_NAM2].enabled = 1u;
                            if (plen >= 2) st->fx[FX_NAM2].p[1] = p[1] & 0x7Fu;
                            dsp_save_params_to_slot(slot);
                        }
                    }
                } else if (slot == st->active_slot && res == 1) {
                    /* Weights genuinely changed on active slot during silent sync: defer reload
                     * until cmd 0x35 arrives with the exact FX enable/routing state (zero burst/click!). */
                    g_silent_active_dirty = 1u;
                }
            } else if (!was_draft) {
                draft_clr((int)slot);
            }
        }
        if (g_ul_owner == src) {
            g_ul_owner = 0u;
            g_ul_kind = UL_KIND_NONE;
            g_ul_corrupt = 0u;
        }
        uint8_t ack[9] = { 0xF0, 0x7D, 0x4E, 0x32, 0x52, (uint8_t)(slot & 0x7Fu), (uint8_t)(ok ? 0 : 1) };
        int an = 7;
        sysex_append_slot_hi(ack, &an, slot_i);
        ack[an++] = 0xF7;
        usb_midi_send_sysex(ack, (uint32_t)an);
        if (ok && !silent) {
            pedal_ui_flash_all(20u);
        }
    } else if (cmd == SYSEX_SET_PARAM && plen >= 2) { /* SET_PARAM (v1.3.46): <param> <value> */
        apply_param(p[0] & 0x7Fu, p[1] & 0x7Fu);
    } else if (cmd == SYSEX_SELECT_SLOT && plen >= 1) { /* SELECT_PRESET: <slot_lo7> [slot_hi7] */
        uint16_t slot = (plen >= 2) ? (uint16_t)(((uint16_t)(p[1] & 0x7Fu) << 7) | (p[0] & 0x7Fu)) : (uint16_t)(p[0] & 0x7Fu);
        if (slot < (uint16_t)DSP_NUM_SLOTS) select_slot_for_app((int)slot);
    } else if (cmd == 0x20u && plen >= 1) { /* SAVE_PARAMS: <slot> */
        int slot_i = resolve_slot_arg(p[0], 0, 0);
        uint8_t status = 1u;
        if (slot_i >= 0 && slot_i < DSP_NUM_SLOTS && !flash_owner_is_busy(&g_flash_owner)) {
            uint32_t prev_draft[DSP_SLOT_MASK_WORDS];
            memcpy(prev_draft, g_draft_bits, sizeof(prev_draft));
            draft_clr(slot_i); /* saved now */
            dsp_save_params_to_slot(slot_i);
            if (!g_booted_from_flash || persist_save_to_flash()) {
                status = 0u;
            } else {
                memcpy(g_draft_bits, prev_draft, sizeof(g_draft_bits));
            }
        }
        uint8_t ack[9] = { 0xF0, 0x7D, 0x4E, 0x32, 0x60, (uint8_t)(slot_i >= 0 ? (slot_i & 0x7Fu) : 0u), status };
        int an = 7;
        sysex_append_slot_hi(ack, &an, slot_i);
        ack[an++] = 0xF7;
        usb_midi_send_sysex(ack, (uint32_t)an);
    } else if (cmd == 0x21u && plen >= 2) { /* CLONE_SLOT: <src_lo7> <dst_lo7> [<src_hi7> <dst_hi7>] */
        int src = (plen >= 4) ? (int)(((uint16_t)(p[2] & 0x7Fu) << 7) | (p[0] & 0x7Fu)) : (int)(p[0] & 0x7Fu);
        int dst = (plen >= 4) ? (int)(((uint16_t)(p[3] & 0x7Fu) << 7) | (p[1] & 0x7Fu)) : (int)(p[1] & 0x7Fu);
        int ok = dsp_clone_slot(src, dst);
        uint8_t ack[9] = { 0xF0, 0x7D, 0x4E, 0x32, 0x61, (uint8_t)(dst & 0x7Fu), (uint8_t)(ok ? 0 : 1) };
        int an = 7;
        sysex_append_slot_hi(ack, &an, dst);
        ack[an++] = 0xF7;
        usb_midi_send_sysex(ack, (uint32_t)an);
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
    } else if (cmd == 0x4Du && plen >= 1) { /* CLEAR_SLOT (v1.3.49, #26): <slot>; reply 0x5B <slot> <status> [slot_hi7] */
        /* status: 0 cleared and saved, 1 refused (slot 0 / the only preset / busy), 2 cleared until power-off
         * (RAM test: nothing is written), 3 cleared but the flash write failed. */
        int slot_i = resolve_slot_arg(p[0], 0, 0);
        uint8_t status = 1u;
        if (slot_i >= 0 && slot_i < DSP_NUM_SLOTS && !flash_owner_is_busy(&g_flash_owner)) {
            if (slot_i != 0 && slot_i == (int)dsp_state()->active_slot) select_next_valid_slot();
            if (dsp_clear_slot(slot_i)) {
                uint32_t prev_draft[DSP_SLOT_MASK_WORDS];
                memcpy(prev_draft, g_draft_bits, sizeof(prev_draft));
                draft_clr(slot_i);
                {
                    uint32_t clr[DSP_SLOT_MASK_WORDS] = { 0u, 0u, 0u, 0u, 0u };
                    clr[(unsigned)slot_i >> 5] = 1u << ((unsigned)slot_i & 31u);
                    autosave_clear_saved_bits(clr);
                }
                if (!g_booted_from_flash) status = 2u;
                else if (persist_save_to_flash()) status = 0u;
                else { memcpy(g_draft_bits, prev_draft, sizeof(g_draft_bits)); status = 3u; }
            }
        }
        uint8_t ack[9] = { 0xF0, 0x7D, 0x4E, 0x32, 0x5B, (uint8_t)(slot_i >= 0 ? (slot_i & 0x7Fu) : 0u), status };
        int an = 7;
        sysex_append_slot_hi(ack, &an, slot_i);
        ack[an++] = 0xF7;
        usb_midi_send_sysex(ack, (uint32_t)an);
        send_ping_reply();
        if (slot_i < (int)PROTO_SLOTS) proto_send_presets();
    } else if (cmd == 0x32u && plen >= FX_NUM_BLOCKS) { /* FX_SET_ORDER: <b0..b8> */
        uint8_t ord[FX_NUM_BLOCKS];
        for (int i = 0; i < FX_NUM_BLOCKS; i++) ord[i] = p[i] & 0x0Fu;
        int ok = dsp_set_chain_order(ord);
        uint8_t ack[8] = { 0xF0, 0x7D, 0x4E, 0x32, 0x72, (uint8_t)(ok ? 0 : 1), 0x00, 0xF7 };
        usb_midi_send_sysex(ack, sizeof(ack));
    } else if (cmd == 0x33u) { /* FX_GET_STATE: reply 0x73 with full 9-block chain + order + NAM1/2 flags */
        send_fx_state_reply();
    } else if (cmd == 0x34u && plen >= EXT_CFG_PAYLOAD_LEN) { /* STOMP_SET_EXT_CFG (ext_cfg.h) */
        ext_cfg_t c = ext_cfg_from_sysex_ex(p, plen);
        dsp_set_ext_stomp_cfg(c.count, c.led_mode, c.cols, c.slots);
        uint8_t ack[7] = { 0xF0, 0x7D, 0x4E, 0x32, 0x74, 0x00, 0xF7 };
        usb_midi_send_sysex(ack, sizeof(ack));
    } else if (cmd == 0x35u && plen >= (8 + FX_NUM_BLOCKS + FX_NUM_BLOCKS * 6)) {
        /* SLOT_SET_STATE (v2.2): silent direct write of 14-block FX chain + 7-bit models + order + optional lanes/split/mics */
        int slot_i = resolve_slot_arg(p[0], 0, 0);
        if (slot_i < 0 || slot_i >= DSP_NUM_SLOTS) return;
        uint8_t slot = (uint8_t)slot_i;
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
        const dsp_state_t *cur_st = dsp_state();
        int cab_rebuild = 0;
        if (slot == cur_st->active_slot) {
            if ((fxb[FX_CAB1].model != CAB_MODEL_CUSTOM && fxb[FX_CAB1].model != cur_st->fx[FX_CAB1].model) ||
                (fxb[FX_CAB2].model != CAB_MODEL_CUSTOM && fxb[FX_CAB2].model != cur_st->fx[FX_CAB2].model)) {
                cab_rebuild = 1;
            } else if (mics_ptr && (memcmp(mics_ptr, cur_st->cab_mic, sizeof(cur_st->cab_mic)) != 0)) {
                cab_rebuild = 1;
            }
        }
        int defer_live = (slot == cur_st->active_slot && (g_silent_active_dirty || cab_rebuild)) ? 1 : 0;
        int ok = dsp_write_slot_state((int)slot, cc_to_f(p[1]), cc_to_f(p[2]), cc_to_f(p[3]),
                                      cc_to_f(p[4]), cc_to_f(p[5]), p[6] & 7u, route_from_wire7_cold(p[7]),
                                      ord, fxb, lanes_ptr, sp_ptr, mics_ptr, defer_live);
        if (ok && defer_live) {
            uint8_t prev_bypass = cur_st->bypass;
            int silent_dirty = (g_silent_active_dirty != 0u);
            uint8_t want_route = route_from_wire7_cold(p[7]);
            g_silent_active_dirty = 0u;
            dsp_select_slot(slot);
            if (!silent_dirty) dsp_state()->bypass = prev_bypass;
            dsp_state()->route_mode = want_route;
        }
        uint8_t ack[9] = { 0xF0, 0x7D, 0x4E, 0x32, 0x75, (uint8_t)(slot & 0x7Fu), (uint8_t)(ok ? 0 : 1) };
        int an = 7;
        sysex_append_slot_hi(ack, &an, slot_i);
        ack[an++] = 0xF7;
        usb_midi_send_sysex(ack, (uint32_t)an);
    } else if (cmd == 0x36u && plen >= 1) {
        /* Legacy MIDI_MAP_SET (0x36): operates on the Global entries (up to 64) in g_mm so older
         * apps keep working identically alongside the v1.4.44 256-entry scoped table (0x6B 0x0F). */
        midi_map_ram_t *mm = midi_map_ram_ensure();
        uint8_t sub = p[0] & 0x07u;
        uint8_t cnt7 = (g_midi_map_count > 127u) ? 127u : (uint8_t)g_midi_map_count;
        if (sub == 3u) {
            uint8_t res = persist_save_header_settings();
            uint8_t ack[9] = { 0xF0, 0x7D, 0x4E, 0x32, 0x76, sub, cnt7, res, 0xF7 };
            usb_midi_send_sysex(ack, sizeof(ack));
            return;
        }
        if (sub == 4u && plen >= 7) {
            uint8_t found = 0u;
            if (mm) {
                for (uint16_t i = 0u; i < g_midi_map_count; i++) {
                    if (mm->scope[i] == MM_SCOPE_GLOBAL &&
                        mm->map[i].msg_type == (p[1] & 0x07u) && mm->map[i].channel == (p[2] & 0x7Fu) &&
                        mm->map[i].number == (p[3] & 0x7Fu)) {
                        mm->fb[i].flags = (uint8_t)((mm->fb[i].flags & MM_FB_LEARNED) | (p[4] & MM_FB_SEND));
                        mm->fb[i].on = p[5] & 0x7Fu;
                        mm->fb[i].off = p[6] & 0x7Fu;
                        found = 1u;
                        break;
                    }
                }
            }
            controller_feedback_invalidate();
            uint8_t ack[9] = { 0xF0, 0x7D, 0x4E, 0x32, 0x76, sub, cnt7, found, 0xF7 };
            usb_midi_send_sysex(ack, sizeof(ack));
            return;
        }
        if (sub == 5u && plen >= 2) {
            uint8_t i = p[1] & 0x7Fu;
            uint8_t r[18] = { 0xF0, 0x7D, 0x4E, 0x32, 0x76, sub, i, cnt7 };
            int n = 8;
            /* Legacy 0x36 sub 5 reads only entries 0..63; indices >= 100 are host flow-control barriers. */
            if (mm && i < MIDI_MAP_MAX && i < g_midi_map_count) {
                const midi_map_entry_t *e = &mm->map[i];
                r[n++] = e->msg_type; r[n++] = e->channel; r[n++] = e->number;
                r[n++] = e->action; r[n++] = e->arg0; r[n++] = e->arg1;
                r[n++] = mm->fb[i].flags & 0x7Fu; r[n++] = mm->fb[i].on; r[n++] = mm->fb[i].off;
            }
            r[n++] = 0xF7;
            usb_midi_send_sysex(r, n);
            return;
        }
        if (sub == 0u) {
            midi_map_clear_all(mm);
        } else if (sub == 1u && plen >= 7 && mm) {
            midi_map_entry_t e;
            midi_map_unpack_entry(&e, p + 1);
            uint16_t before = g_midi_map_count;
            int idx = midi_map_put_scoped(mm->map, mm->scope, &g_midi_map_count, (uint16_t)MIDI_MAP_MAX, &e, MM_SCOPE_GLOBAL);
            if (idx >= (int)before) memset(&mm->fb[idx], 0, sizeof(midi_fb_t));
            controller_feedback_invalidate();
        }
        cnt7 = (g_midi_map_count > 127u) ? 127u : (uint8_t)g_midi_map_count;
        uint8_t ack[8] = { 0xF0, 0x7D, 0x4E, 0x32, 0x76, sub, cnt7, 0xF7 };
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
         * later parts add to it. Reply 0x1D <slot|0x7F> <part> <0 ok | 1 a record was bad> [slot_hi7]. */
        int slot_arg = resolve_slot_arg(p[0], 1, 0);
        uint8_t wire = (slot_arg >= 0) ? (uint8_t)(slot_arg & 0x7Fu) : 0x7Fu;
        uint8_t tag = (slot_arg < 0) ? (uint8_t)PT_SLOT_LIVE : (uint8_t)slot_arg;
        int ok = pt_wire_put(tag, (p[1] & 0x7Fu) == 0u, p + 3, plen - 3);
        uint8_t ack[10] = { 0xF0, 0x7D, 0x4E, 0x32, 0x1D, wire, (uint8_t)(p[1] & 0x7Fu), (uint8_t)(ok ? 0u : 1u) };
        int an = 8;
        sysex_append_slot_hi(ack, &an, slot_arg);
        ack[an++] = 0xF7;
        usb_midi_send_sysex(ack, (uint32_t)an);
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
    } else if (cmd == 0x3Bu && plen >= 33) { /* FX_SET_EQ_EXT: <slot|0x7F> <32 eq bytes> [<lo> <hi> [<block>]] */
        int slot_arg = resolve_slot_arg(p[0], 1, 0);
        eq_ext_cfg_t eq;
        for (int i = 0; i < EQ_EXT_MAX_BANDS; i++) {
            eq.bands[i].freq_cc = p[1 + i * 3]     & 0x7Fu;
            eq.bands[i].gain_cc = p[1 + i * 3 + 1] & 0x7Fu;
            eq.bands[i].q_cc    = p[1 + i * 3 + 2] & 0x7Fu;
        }
        eq.level_cc = p[31] & 0x7Fu;
        eq.flags    = (p[32] | EQ_FLAG_VALID) & 0x7Fu;
        uint8_t blk = (plen >= 36) ? (uint8_t)(p[35] & 0x7Fu) : 0x7Fu;
        if (blk < FX_NUM_BLOCKS && cold_code_ready()) {
            dsp_set_eq_ext_block(slot_arg, (int)blk, &eq);
            if (blk == FX_EQ) dsp_set_eq_cut(slot_arg, p[33], p[34]);
        } else {
            dsp_set_eq_ext(slot_arg, &eq);
            if (plen >= 35) dsp_set_eq_cut(slot_arg, p[33], p[34]); /* v1.2.11+: <lo_cut> <hi_cut> */
        }
        uint8_t ack[9] = { 0xF0, 0x7D, 0x4E, 0x32, 0x7B, (uint8_t)(slot_arg >= 0 ? (slot_arg & 0x7Fu) : 0x7Fu), 0x00 };
        int an = 7;
        sysex_append_slot_hi(ack, &an, slot_arg);
        ack[an++] = 0xF7;
        usb_midi_send_sysex(ack, (uint32_t)an);
    } else if (cmd == 0x3Cu && plen >= 1 + (int)KNOB_MAP_WIRE) { /* KNOB_SET_MAP: <slot|0x7F> <12 or 16 bytes> */
        int slot_arg = resolve_slot_arg(p[0], 1, 0);
        knob_map_t m;
        knob_map_from_wire(&m, &p[1], plen - 1);
        dsp_set_knob_map(slot_arg, &m);
        uint8_t ack[9] = { 0xF0, 0x7D, 0x4E, 0x32, 0x7C, (uint8_t)(slot_arg >= 0 ? (slot_arg & 0x7Fu) : 0x7Fu), 0x00 };
        int an = 7;
        sysex_append_slot_hi(ack, &an, slot_arg);
        ack[an++] = 0xF7;
        usb_midi_send_sysex(ack, (uint32_t)an);
    } else if (cmd == 0x3Du && plen >= 2) { /* STOMP_LOCK_MASK (#7): <lo7> <hi7> -> reply 0x7D */
        uint16_t mask = (uint16_t)((p[0] & 0x7Fu) | ((uint16_t)(p[1] & 0x7Fu) << 7));
        dsp_state()->stomp_lock_mask = mask;
        (void)persist_save_header_settings();
        uint8_t ack[8] = { 0xF0, 0x7D, 0x4E, 0x32, 0x7D, (uint8_t)(mask & 0x7Fu), (uint8_t)((mask >> 7) & 0x7Fu), 0xF7 };
        usb_midi_send_sysex(ack, sizeof(ack));
    } else if (cmd == 0x3Eu && plen >= 2) { /* SLOT_DRAFT: <slot> <1 = holds unsaved edits | 0 = saved> */
        int slot_i = resolve_slot_arg(p[0], 0, 0);
        if (slot_i >= 0 && slot_i < DSP_NUM_SLOTS) {
            if (p[1] & 1u) draft_set(slot_i);
            else draft_clr(slot_i);
        }
        uint8_t ack[9] = { 0xF0, 0x7D, 0x4E, 0x32, 0x7E, (uint8_t)(slot_i >= 0 ? (slot_i & 0x7Fu) : 0u), (uint8_t)(p[1] & 1u) };
        int an = 7;
        sysex_append_slot_hi(ack, &an, slot_i);
        ack[an++] = 0xF7;
        usb_midi_send_sysex(ack, (uint32_t)an);
    } else if (cmd == 0x3Fu && plen >= 6) { /* FX_SET_TONE: <slot|0x7F> <dly_lo> <dly_hi> <rev_lo> <rev_hi> <flags> [<dly_duck>] [<frz_motion>] [<rev_ext>] */
        int slot_arg = resolve_slot_arg(p[0], 1, 0);
        fx_tone_cfg_t t;
        fx_tone_default(&t);
        t.dly_lo_cc   = p[1] & 0x7Fu;
        t.dly_hi_cc   = p[2] & 0x7Fu;
        t.rev_lo_cc   = p[3] & 0x7Fu;
        t.rev_hi_cc   = p[4] & 0x7Fu;
        t.flags       = p[5] & 0x7Fu;
        if (plen >= 7) t.dly_duck_cc = p[6] & 0x7Fu;
        if (plen >= 8) t.frz_motion_cc = p[7] & 0x7Fu;
        else if (slot_arg < 0 || slot_arg == (int)dsp_state()->active_slot)
            t.frz_motion_cc = dsp_state()->fx_tone.frz_motion_cc; /* apps before v1.5.10 keep Motion */
        dsp_set_fx_tone(slot_arg, &t);
        if (plen >= 9) dsp_set_rev_ext(slot_arg, p[8]); /* apps before v1.5.14 leave it as it is */
        uint8_t ack[9] = { 0xF0, 0x7D, 0x4E, 0x32, 0x7F, (uint8_t)(slot_arg >= 0 ? (slot_arg & 0x7Fu) : 0x7Fu), 0x00 };
        int an = 7;
        sysex_append_slot_hi(ack, &an, slot_arg);
        ack[an++] = 0xF7;
        usb_midi_send_sysex(ack, (uint32_t)an);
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
            dsp_set_tempo_div(resolve_slot_arg(p[1], 1, 0), p[2] & 0x7Fu, p[3] & 0x7Fu);
            (void)dsp_tempo_apply();
            send_fx_state_reply();
        } else if (op == 3u && plen >= 2 + FX_NUM_BLOCKS) {
            int slot_arg = resolve_slot_arg(p[1], 1, 0);
            for (uint8_t b = 0; b < FX_NUM_BLOCKS; b++)
                dsp_set_tempo_div(slot_arg, b, p[2 + b] & 0x7Fu);
            (void)dsp_tempo_apply();
            send_fx_state_reply();
        } else if (op == 4u && plen >= 2) {
            /* Optional BPM in 0x4F 04 is intentionally volatile (not persisted to QSPI flash)
             * so live controllers can update song tempo without flash wear (#141). */
            uint8_t what = p[1] & 0x7Fu;
            if (what <= 2u && (plen == 2 || plen == 4)) {
                if (what == 1u) { fx_beat_one(); pedal_ui_flash_all(10u); }
                else if (what == 2u) { fx_beat_free(); }
                uint16_t was = dsp_state()->bpm_x10;
                if (plen == 4) {
                    dsp_set_bpm((uint16_t)(((uint16_t)(p[2] & 0x7Fu) << 7) | (p[3] & 0x7Fu)));
                }
                if (was != dsp_state()->bpm_x10) {
                    g_midi_clk.locked   = 0u;
                    g_midi_clk.pend_cnt = 0;
                    (void)dsp_tempo_apply();
                    send_fx_state_reply();
                }
            }
        }
    } else if (cmd == 0x53u && plen >= 1) { /* SPECTRUM (v1.3.54): <block | 0x7F off>, see spectrum_tick */
        spectrum_request(p[0] & 0x7Fu);
    } else if (cmd == 0x54u) { /* FLUSH_PERSIST (v1.3.60): write RAM preset bank to QSPI flash once */
        handle_flush_persist();
    } else if (cmd == 0x55u && plen >= 1) { /* SLOT_ASSET_INFO (v1.3.60): <slot> -> reply 0x1E */
        int slot_i = resolve_slot_arg(p[0], 0, 0);
        if (slot_i >= 0 && slot_i < DSP_NUM_SLOTS) handle_slot_asset_info(slot_i);
    } else if (cmd == 0x56u && plen >= 6) { /* SLOT_ASSET_READ (v1.3.60): <slot> <kind> <off> <len> -> reply 0x1F */
        handle_slot_asset_read(p);
    } else if (cmd == 0x57u && plen >= 33) { /* DYNEQ_SET (v1.3.61, #33): <slot|0x7F> <32 B bands> [<block>, v1.3.73] -> reply 0x4C */
        dyneq_sysex_set(p, plen);
    } else if (cmd == 0x58u && plen >= 1) { /* DYNEQ_GET (v1.3.61, #33): <slot|0x7F> [<block>, v1.3.73] -> reply 0x4C */
        send_dyneq_state(p[0] & 0x7Fu, (plen >= 2) ? (uint8_t)(p[1] & 0x7Fu) : 0x7Fu);
    } else if (cmd == 0x59u && plen >= 10) { /* NAM_CAL_SET (v1.3.62): <slot|0x7F> <flags> <4 x 2x7b> -> reply 0x4D */
        nam_cal_sysex_set(p);
    } else if (cmd == 0x5Au && plen >= 1) { /* NAM_CAL_GET (v1.3.62): <slot|0x7F> -> reply 0x4D */
        send_nam_cal_state(p[0] & 0x7Fu);
    } else if (cmd == 0x5Bu && plen >= 5) { /* EQ_CUT_BLK_SET (v1.3.62): <slot|0x7F> <blk> <lo> <hi> <slopes> -> reply 0x4E */
        eq_cut_blk_sysex_set(p);
    } else if (cmd == 0x5Cu && plen >= 1) { /* EQ_CUT_BLK_GET (v1.3.62): <slot|0x7F> -> reply 0x4E */
        send_eq_cut_blk_state(p[0] & 0x7Fu);
    } else if (cmd == 0x22u) { /* AUTOSAVE_GET (v1.3.6+): optional <page 0..9> -> reply 0x62 */
        if (plen >= 1) {
            send_autosave_state_page(p[0] & 0x7Fu);
        } else {
            send_autosave_state();
        }
    } else if (cmd == 0x23u && plen >= 1) { /* AUTOSAVE_SET: <0 off | 1 on>, kept in flash + LED chase; reply 0x62 */
        autosave_apply_and_chase((p[0] & 1u) != 0u);
    } else if (cmd == 0x24u && plen >= 3) { /* AUTOSAVE_TAKEN: <mask lo7 mid7 hi2> [<page 0..9>]; reply 0x62 */
        uint16_t m = (uint16_t)((p[0] & 0x7Fu) | ((uint16_t)(p[1] & 0x7Fu) << 7) | ((uint16_t)(p[2] & 0x03u) << 14));
        uint8_t page = (plen >= 4) ? (p[3] & 0x7Fu) : 0u;
        if (page >= 10u) page = 9u;
        autosave_clear_page_mask(page, m);
        (void)persist_save_header_settings();
        if (plen >= 4) {
            send_autosave_state_page(page);
        } else {
            send_autosave_state();
        }
    } else if (cmd == 0x25u && plen >= 1) { /* SLOT_GET_STATE: <slot>; reply 0x63 = 0x73 dump of the stored preset + 7 scalars */
        static dsp_state_t view;
        int slot_i = resolve_slot_arg(p[0], 0, 0);
        if (slot_i >= 0 && slot_i < DSP_NUM_SLOTS && dsp_slot_view(slot_i, &view)) {
            send_fx_state(&view, 0x63u, 1);
        } else {
            uint8_t nak[8] = { 0xF0, 0x7D, 0x4E, 0x32, 0x63, (uint8_t)(slot_i >= 0 ? (slot_i & 0x7Fu) : 0u) };
            int an = 6;
            sysex_append_slot_hi(nak, &an, slot_i);
            nak[an++] = 0xF7;
            usb_midi_send_sysex(nak, (uint32_t)an);
        }
    } else if (cmd == 0x4Au) { /* FW_INSTALLED_MATCH: reply 0x6F <0 same | 1 different | 2 none | 3 unreadable> */
        if (!g_fwcmp.active) fw_compare_start();
    } else if (cmd == 0x40u) { /* FLASH_RO_INFO: init FlexSPI1 + return JEDEC ID, size & openrig_installed */
        qspi_ro_info_t info;
        memset(&info, 0, sizeof(info));
        int ok = 0;
        if (flash_owner_try_acquire(&g_flash_owner, FLASH_BACKUP)) {
            ok = qspi_ro_init(&info);
            if (ok) qspi_save_pins();
            (void)flash_owner_release(&g_flash_owner, FLASH_BACKUP);
        }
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
        uint8_t sha1[32], sha2[32];
        memset(sha1, 0, sizeof(sha1));
        memset(sha2, 0, sizeof(sha2));
        uint8_t status = 1u;
        uint8_t tried_mask = 0u;
        uint8_t fail_stage = 0u;
        uint32_t diff_off = 0xFFFFFFFFu, diff_w1 = 0u, diff_w2 = 0u;
        if (flash_owner_try_acquire(&g_flash_owner, FLASH_BACKUP)) {
            g_backup_led_mode = 1u;
            g_backup_led_ticks = 600u;
            backup_led_render(); /* latch steady flat-DC blue indicator once before QSPI read */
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
            /* Legacy fail_stage has only four bits per stage. */
            for (uint8_t m = start_mode; m < QSPI_MODE_1BIT_STD_IP; m++) {
                if (m != qspi_ro_get_mode()) {
                    if (!qspi_ro_set_mode(m)) {
                        fail_stage |= (uint8_t)(1u << m);
                        continue;
                    }
                    qspi_save_pins();
                }
                tried_mask |= (uint8_t)(1u << m);
                uint32_t doff = 0xFFFFFFFFu, w1 = 0u, w2 = 0u;
                if (!qspi_ro_quick_probe(&doff, &w1, &w2, qspi_tx_keepalive)) {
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
            (void)flash_owner_release(&g_flash_owner, FLASH_BACKUP);
        }
        uint8_t syx[52];
        int o = 0;
        syx[o++] = 0xF0u; syx[o++] = 0x7Du; syx[o++] = 0x4Eu; syx[o++] = 0x32u;
        syx[o++] = 0x69u;
        syx[o++] = status;
        o += pack7_bytes(sha1, 32, syx + o);
        syx[o++] = 0xF7u;
        usb_midi_flush_tx(100u);
        usb_midi_send_sysex(syx, o);
    } else if (cmd == 0x2Eu && plen >= 1 && p[0] == 1u) { /* FLASH_RO_PREPARE 1: the check pass's CRCs */
        /* Replies F0 7D 4E 32 2E 10 <part> <parts> <pack7: 128 x CRC-32 LE> F7, 128 sectors a
         * part, so the editor checks every sector of its saved image against the check pass.
         * Optional <first part> <count>: the editor asks a few parts at a time, as many as its
         * MIDI input has buffers for (all 32 at once overran a 16-buffer WinMM input). */
        flash_owner_t ow = flash_owner_get(&g_flash_owner);
        if ((ow != FLASH_IDLE && ow != FLASH_BACKUP) || g_flash_owner.pending_reboot != 0u) return;
        const uint32_t *crcs;
        uint32_t n = flash_bk_check_crcs(&crcs, qspi_ro_get_info()->flash_size);
        uint32_t parts = (n + 127u) / 128u;
        uint32_t from = 0u, to = parts;
        if (plen >= 3) {
            from = p[1] & 0x7Fu;
            to = from + (p[2] & 0x7Fu);
            if (to > parts) to = parts;
        }
        uint8_t *syx = flash_bk_scratch();
        for (uint32_t part = from; part < to && part < 127u; part++) {
            uint32_t first = part * 128u, cnt = n - first;
            if (cnt > 128u) cnt = 128u;
            int o = 0;
            syx[o++] = 0xF0u; syx[o++] = 0x7Du; syx[o++] = 0x4Eu; syx[o++] = 0x32u;
            syx[o++] = 0x2Eu; syx[o++] = 0x10u; syx[o++] = (uint8_t)part; syx[o++] = (uint8_t)parts;
            o += pack7_bytes((const uint8_t *)(crcs + first), (int)(cnt * 4u), syx + o);
            syx[o++] = 0xF7u;
            (void)usb_midi_wait_room(o, 200u);
            usb_midi_send_sysex(syx, o);
            usb_midi_tx_service();
        }
        g_backup_led_ticks = 300u;
    } else if (cmd == 0x2Eu) { /* FLASH_RO_PREPARE (v1.3.70, #31): read mode + check pass */
        /* Reply F0 7D 4E 32 2E <status> <mode> <tried_mask> <probe_fail_mask> [diag] F7; status 0 ok,
         * 1 flash not ready, 2 no backup buffers (use 0x41 + 0x43), 4 check pass failed. Progress
         * meanwhile: 0x4A verify ticks with pass 3. With payload 1: the CRCs (above). */
        uint8_t status = 1u, mode = 0u, tried = 0u, probe_fail = 0u;
        uint32_t last_doff = 0xFFFFFFFFu, last_w1 = 0u, last_w2 = 0u;
        int can_prepare = (!g_flash_owner.pending_reboot) &&
                          (flash_owner_get(&g_flash_owner) == FLASH_BACKUP ||
                           flash_owner_try_acquire(&g_flash_owner, FLASH_BACKUP));
        if (can_prepare) {
            g_backup_led_mode = 1u;
            g_backup_led_ticks = 600u;
            backup_led_render();
            if (!g_bk_codec_held) {
                codec_pause_for_flash();
                g_bk_codec_held = 1u;
            }
            if (qspi_ensure_ready()) {
                status = flash_bk_ready(qspi_ro_get_info()->flash_size) ? 0u : 2u;
            }
            if (status == 0u) {
                /* The fastest mode whose quick double-read probe passes (as 0x41 escalates); weak
                 * cells fail every mode alike, so none passing still settles on the most careful. */
                uint8_t start_mode = qspi_ro_get_mode();
                const qspi_ro_info_t *qi = qspi_ro_get_info();
                if (start_mode == QSPI_MODE_QUAD && qi->jedec_mfg == 0xEFu && qi->jedec_type == 0x70u &&
                    qi->jedec_cap == 0x18u) {
                    start_mode = QSPI_MODE_1BIT_FAST;
                }
                uint8_t chosen = 0xFFu, last_ok = 0xFFu;
                for (uint8_t m = start_mode; m < QSPI_MODE_COUNT; m++) {
                    if (m != qspi_ro_get_mode()) {
                        if (!qspi_ro_set_mode(m)) continue;
                        qspi_save_pins();
                    }
                    tried |= (uint8_t)(1u << m);
                    last_ok = m;
                    /* A read error can fail the probe before it records a mismatch. */
                    uint32_t doff = 0xFFFFFFFFu, w1 = 0u, w2 = 0u;
                    if (qspi_ro_quick_probe(&doff, &w1, &w2, qspi_tx_keepalive)) {
                        chosen = m;
                        break;
                    }
                    probe_fail |= (uint8_t)(1u << m);
                    if (doff != 0xFFFFFFFFu || last_doff == 0xFFFFFFFFu) {
                        last_doff = doff;
                        last_w1 = w1;
                        last_w2 = w2;
                    }
                    qspi_tx_keepalive();
                }
                if (chosen == 0xFFu) chosen = last_ok;
                if (chosen == 0xFFu) {
                    status = 1u;
                } else {
                    if (chosen != qspi_ro_get_mode() && qspi_ro_set_mode(chosen)) qspi_save_pins();
                    mode = qspi_ro_get_mode();
                    sha_prog_begin(3u, mode, qi->flash_size / 4096u);
                    if (!flash_bk_check_pass(&k_flash_bk_io, qi->flash_size, qspi_tx_keepalive)) status = 4u;
                    sha_prog_end();
                }
            }
            if (status == 0u) {
                g_backup_led_mode = 2u;
                g_backup_led_ticks = 300u; /* 3 s watchdog: the editor keeps it alive with 0x2F */
            } else {
                g_backup_led_mode = 0u;
                g_backup_led_ticks = 0u;
                backup_release_codec();
                (void)flash_owner_release(&g_flash_owner, FLASH_BACKUP);
            }
        }
        uint8_t ack[28] = { 0xF0u, 0x7Du, 0x4Eu, 0x32u, 0x2Eu, status, mode, tried, probe_fail };
        int o = 9;
        if (probe_fail != 0u) {
            uint8_t raw15[15];
            qspi_ro_get_sr(raw15);
            for (unsigned i = 0; i < 4u; i++) {
                raw15[3 + i] = (uint8_t)(last_doff >> (8u * i));
                raw15[7 + i] = (uint8_t)(last_w1 >> (8u * i));
                raw15[11 + i] = (uint8_t)(last_w2 >> (8u * i));
            }
            o += pack7_bytes(raw15, 15, ack + 9);
        }
        ack[o++] = 0xF7u;
        usb_midi_flush_tx(100u);
        usb_midi_send_sysex(ack, o);
    } else if (cmd == 0x2Fu && plen >= 6) { /* FLASH_RO_READ_VERIFIED (v1.3.70, #31): <off_5B> <count 1..16> */
        if (g_flash_owner.pending_reboot ||
            (flash_owner_get(&g_flash_owner) != FLASH_BACKUP &&
             !flash_owner_try_acquire(&g_flash_owner, FLASH_BACKUP))) {
            return;
        }
        uint32_t off = unpack_u32_5(p) & ~(FLASH_BK_CHUNK - 1u);
        uint32_t cnt = p[5] & 0x7Fu;
        if (cnt < 1u) cnt = 1u;
        if (cnt > 16u) cnt = 16u;
        if (!g_bk_codec_held) {
            codec_pause_for_flash();
            g_bk_codec_held = 1u;
        }
        if (!qspi_ensure_ready()) {
            backup_release_codec();
            (void)flash_owner_release(&g_flash_owner, FLASH_BACKUP);
            return;
        }
        const qspi_ro_info_t *qi = qspi_ro_get_info();
        g_backup_led_mode = 2u;
        g_backup_led_ticks = 300u; /* 3s watchdog */
        for (uint32_t k = 0; k < cnt; k++) {
            uint32_t coff = off + k * FLASH_BK_CHUNK;
            if (!qi->ready || coff >= qi->flash_size) break;
            uint32_t clen = qi->flash_size - coff;
            if (clen > FLASH_BK_CHUNK) clen = FLASH_BK_CHUNK;
            uint32_t sec = coff / FLASH_BK_SECTOR;
            int st = flash_bk_load_sector(&k_flash_bk_io, qi->flash_size, sec);
            for (uint8_t next_mode = (uint8_t)(qspi_ro_get_mode() + 1u);
                 st == FLASH_BK_UNSTABLE && next_mode < QSPI_MODE_COUNT;
                 next_mode++) {
                qspi_tx_keepalive();
                if (!qspi_ro_set_mode(next_mode)) continue;
                qspi_save_pins();
                flash_bk_invalidate();
                st = flash_bk_load_sector(&k_flash_bk_io, qi->flash_size, sec);
            }
            g_backup_pct = (uint8_t)((((coff + clen) >> 8) * 100u) / ((qi->flash_size >> 8) ? (qi->flash_size >> 8) : 1u));
            backup_led_render();
            send_flash_vchunk(coff, clen, st);
        }
    } else if (cmd == 0x42u && plen >= 7) { /* FLASH_RO_READ_CHUNK: <off_5B> <len_hi7> <len_lo7> (up to 512B) */
        int already_bk = (flash_owner_get(&g_flash_owner) == FLASH_BACKUP && !g_flash_owner.pending_reboot);
        if (!already_bk && !flash_owner_try_acquire(&g_flash_owner, FLASH_BACKUP)) return;
        uint32_t off = unpack_u32_5(p);
        uint32_t len = ((uint32_t)(p[5] & 0x7Fu) << 7) | (uint32_t)(p[6] & 0x7Fu);
        if (!qspi_ensure_ready()) {
            if (!already_bk) (void)flash_owner_release(&g_flash_owner, FLASH_BACKUP);
            return;
        }
        send_flash_chunk_reply(off, len);
        if (!already_bk) (void)flash_owner_release(&g_flash_owner, FLASH_BACKUP);
    } else if (cmd == 0x43u && plen >= 6) { /* FLASH_RO_READ_BURST: <off_5B> <count 1..16 x 512B> */
        if (g_flash_owner.pending_reboot ||
            (flash_owner_get(&g_flash_owner) != FLASH_BACKUP &&
             !flash_owner_try_acquire(&g_flash_owner, FLASH_BACKUP))) {
            return;
        }
        uint32_t off = unpack_u32_5(p);
        uint32_t cnt = p[5] & 0x7Fu;
        if (cnt < 1u) cnt = 1u;
        if (cnt > 16u) cnt = 16u;
        if (!g_bk_codec_held) {
            codec_pause_for_flash();
            g_bk_codec_held = 1u;
        }
        if (!qspi_ensure_ready()) {
            backup_release_codec();
            (void)flash_owner_release(&g_flash_owner, FLASH_BACKUP);
            return;
        }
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
        if (flash_owner_get(&g_flash_owner) == FLASH_BACKUP || !flash_owner_is_busy(&g_flash_owner)) {
            backup_release_codec();
            (void)flash_owner_release(&g_flash_owner, FLASH_BACKUP);
            if (p[0] == 0u) {
                g_backup_led_mode = 3u;
                g_backup_led_ticks = 150u; /* 1.5s steady green confirmation (visual only; flash is idle) */
                backup_led_render();
            } else {
                g_backup_led_mode = 0u;
                g_backup_led_ticks = 0u;
            }
        }
    } else if (cmd == 0x45u) { /* FLASH_WRITE_BEGIN: "ORFW" <start_5B> <total_5B> */
        uint8_t status = 1u;
        if (!flash_owner_is_busy(&g_flash_owner) &&
            plen >= 14 &&
            p[0] == 0x4Fu && p[1] == 0x52u && p[2] == 0x46u && p[3] == 0x57u) {
            uint32_t start = unpack_u32_5(p + 4);
            uint32_t total = unpack_u32_5(p + 9);
            if (qspi_ensure_ready()) {
                const qspi_ro_info_t *qi = qspi_ro_get_info();
                if ((start & 0xFFFu) == 0u &&
                    total > 0u &&
                    start < qi->flash_size &&
                    total <= (qi->flash_size - start) &&
                    flash_owner_try_acquire(&g_flash_owner, FLASH_INSTALL)) {
                    g_fw_unlocked = 1u;
                    g_fw_start = start;
                    g_fw_total = total;
                    g_fw_done_bytes = 0u;
                    memset(g_fw_sec_buf, 0xFF, sizeof(g_fw_sec_buf));
                    g_backup_led_mode = 2u;
                    g_backup_pct = 0u;
                    g_backup_led_ticks = 600u;
                    backup_led_render();
                    if (!g_bk_codec_held) {
                        codec_pause_for_flash();
                        g_bk_codec_held = 1u;
                    }
                    status = 0u;
                }
            }
        }
        uint8_t ack[7] = { 0xF0u, 0x7Du, 0x4Eu, 0x32u, 0x6Bu, status, 0xF7u };
        usb_midi_flush_tx(100u);
        usb_midi_send_sysex(ack, sizeof(ack));
        usb_midi_flush_tx(100u);
    } else if (cmd == 0x46u && plen >= 3) { /* FLASH_WRITE_CHUNK: <sec_off_hi7> <sec_off_lo7> <7-bit groups...> */
        if (g_fw_unlocked && flash_owner_get(&g_flash_owner) == FLASH_INSTALL) {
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
        if (g_fw_unlocked && flash_owner_get(&g_flash_owner) == FLASH_INSTALL) {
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
                    if (!g_bk_codec_held) {
                        codec_pause_for_flash();
                        g_bk_codec_held = 1u;
                    }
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
        uint8_t sha[32];
        memset(sha, 0, sizeof(sha));
        uint8_t status = 1u;
        int ok = 0;

        if (flash_owner_get(&g_flash_owner) != FLASH_INSTALL) {
            if (action == 3u && !flash_owner_is_busy(&g_flash_owner)) {
                g_fw_unlocked = 0u;
                g_backup_led_mode = 0u;
                g_backup_led_ticks = 0u;
                backup_release_codec();
                status = 0u;
            }
        } else {
            g_fw_unlocked = 0u;
            if (action == 3u) {
                g_backup_led_mode = 0u;
                g_backup_led_ticks = 0u;
                backup_release_codec();
                (void)flash_owner_release(&g_flash_owner, FLASH_INSTALL);
                status = 0u;
            } else if (action <= 2u) {
                g_backup_led_mode = 1u;
                g_backup_led_ticks = 600u;
                backup_led_render(); /* steady flat-DC blue indicator during post-write SHA-256 verify */
                if (!g_bk_codec_held) {
                    codec_pause_for_flash();
                    g_bk_codec_held = 1u;
                }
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
                             * sectors 0x00000..0x38000 - NEVER overwrite an existing CRC-valid preset
                             * bank at 0x100000/0x110000 with volatile RAM! */
                            if (!persist_flash_pool_valid()) {
                                if (!flash_owner_begin_finalize(&g_flash_owner)) {
                                    ok = 0;
                                } else {
                                    g_install_finalize_write = 1u;
                                    preset_store_set_install_finalize(1);
                                    pt_set_install_finalize(1);
                                    if (!persist_save_to_flash_locked()) ok = 0;
                                    pt_set_install_finalize(0);
                                    preset_store_set_install_finalize(0);
                                    g_install_finalize_write = 0u;
                                }
                            }
                        } else {
                            ok = 0;
                        }
                        /* Restore AK4619VN I2C pins so live audio/input trim resumes immediately without reboot! */
                        codec_restore_i2c_pins();
                    }
                }
                if (flash_owner_get(&g_flash_owner) == FLASH_INSTALL_FINALIZE) {
                    (void)flash_owner_end_finalize(&g_flash_owner);
                } else {
                    (void)flash_owner_release(&g_flash_owner, FLASH_INSTALL);
                }
                backup_release_codec();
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
            } else {
                (void)flash_owner_release(&g_flash_owner, FLASH_INSTALL);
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
            /* Restore Stock: brief steady green confirmation + WinMM-safe USB grace window */
            g_backup_led_mode = 3u;
            g_backup_led_ticks = 100u;
            backup_led_render();
            schedule_reboot(1u);
        }
    } else if (cmd == 0x49u) { /* FLASH_GET_FCB: send 512-byte NXP ROM-verified FCB in two 256B 0x6E replies */
        if (flash_owner_try_acquire(&g_flash_owner, FLASH_BACKUP)) {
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
            (void)flash_owner_release(&g_flash_owner, FLASH_BACKUP);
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
         * group 5 = AD_B1 (GPIO1, pin 16-31, mux base 0x0FC, gpio_pin = pin+16)
         * value: 0=LOW, 1=HIGH, 2=restore (input, hi-Z) */
#ifdef TONEX_ONE_PLUS
        uint8_t ack[10] = { 0xF0, 0x7D, 0x4E, 0x32, 0x45,
                            p[0] & 0x7Fu, p[1] & 0x7Fu, p[2] & 0x7Fu, 0x7Fu, 0xF7 };
        usb_midi_send_sysex(ack, sizeof(ack));
#else
        gpio_probe_pin_t gp;
        int is_ik129 = 0;
#ifdef TONEX_PEDAL_IK129
        is_ik129 = 1;
#endif
        if (!gpio_probe_validate(p[0], p[1], p[2], is_ik129, &gp)) {
            uint8_t ack[10] = { 0xF0, 0x7D, 0x4E, 0x32, 0x45,
                                p[0] & 0x7Fu, p[1] & 0x7Fu, p[2] & 0x7Fu, 0x7Fu, 0xF7 };
            usb_midi_send_sysex(ack, sizeof(ack));
        } else {
            uint8_t grp = p[0], pin_idx = p[1], val = p[2];
            volatile uint32_t *mux_reg = (volatile uint32_t *)(0x401F8000u + gp.mux_offset);
            volatile uint32_t *dr, *gdir;
            if (gp.gpio_port == 0u)      { dr = &GPIO1_DR; gdir = &GPIO1_GDIR; }
            else if (gp.gpio_port == 1u) { dr = &GPIO2_DR; gdir = &GPIO2_GDIR; }
            else                         { dr = &GPIO3_DR; gdir = &GPIO3_GDIR; }
            uint32_t mask = 1u << gp.gpio_pin;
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
        }
#endif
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
    } else if (cmd == 0x0Eu && plen >= 1) { /* HW (v1.3.74-pedal.8, #25), reply 0x0E <sub> ...:
         * 0 = hardware report (hw_report.h): 0x0E 0 <count> <count x 8 nibbles>;
         * 1 <o0..o3> <save> = set each LED's colour order (board_led_set_order), saved to flash with
         *     save = 1 when OpenRig is installed; 2 = get. Reply 0x0E 1 <o0..o3> <saved: 0 yes,
         *     1 unchanged, 2 not here (RAM boot / no header yet), 3 failed, 0x7F not asked>. */
        uint8_t sub = p[0];
        if (sub == 0u) {
            uint32_t w[HW_REPORT_WORDS];
            int n = hw_report_words(w);
            uint8_t out[7 + HW_REPORT_WORDS * 8 + 1];
            int k = 0;
            out[k++] = 0xF0; out[k++] = 0x7D; out[k++] = 0x4E; out[k++] = 0x32; out[k++] = 0x0E;
            out[k++] = 0u; out[k++] = (uint8_t)n;
            for (int i = 0; i < n; i++) {
                for (int s = 7; s >= 0; s--) out[k++] = (uint8_t)((w[i] >> (s * 4)) & 0x0Fu);
            }
            out[k++] = 0xF7;
            usb_midi_send_sysex(out, k);
        } else if (sub == 1u || sub == 2u) {
            uint8_t saved = 0x7Fu;
            if (sub == 1u && plen >= 6) {
                for (int i = 0; i < 4; i++) board_led_set_order(i, p[1 + i]);
                if (p[5] == 1u) {
                    g_led_order_saved = 1u; /* the user's order from now on, over the fingerprint */
                    saved = persist_save_header_settings();
                }
            }
            uint8_t ack[12] = { 0xF0, 0x7D, 0x4E, 0x32, 0x0E, 1u,
                                board_led_get_order(0), board_led_get_order(1),
                                board_led_get_order(2), board_led_get_order(3), saved, 0xF7 };
            usb_midi_send_sysex(ack, sizeof(ack));
        }
#ifdef TONEX_PEDAL_IK129
    } else if (cmd == 0x0Cu && plen >= 1) { /* IK125_DIAG: 0=status(->0x0D), 1=led, 2=disp, 3=clear */
        uint8_t sub = p[0];
        if (sub == 0u) {
            const ik125_panel_state_t *ps = ik125_panel_state();
            uint16_t btns = 0u;
            for (unsigned b = 0u; b < IK125_NUM_BTNS; b++) {
                if (ps->btns[b] == 0u) btns |= (uint16_t)(1u << b);
            }
            uint8_t out[26];
            int k = 0;
            out[k++] = 0xF0u; out[k++] = 0x7Du; out[k++] = 0x4Eu; out[k++] = 0x32u; out[k++] = 0x0Du;
            out[k++] = ps->uart_idx & 0x7Fu;
            out[k++] = ps->ready & 0x7Fu;
            out[k++] = ps->knobs_valid & 0x7Fu;
            out[k++] = (uint8_t)(btns & 0x7Fu);
            out[k++] = (uint8_t)((btns >> 7) & 0x7Fu);
            out[k++] = (uint8_t)(ps->tx_bytes & 0x7Fu);
            out[k++] = (uint8_t)((ps->tx_bytes >> 7) & 0x7Fu);
            out[k++] = (uint8_t)(ps->rx_bytes & 0x7Fu);
            out[k++] = (uint8_t)((ps->rx_bytes >> 7) & 0x7Fu);
            out[k++] = (uint8_t)(ps->rx_ok & 0x7Fu);
            out[k++] = (uint8_t)((ps->rx_ok >> 7) & 0x7Fu);
            out[k++] = (uint8_t)(ps->rx_crc_err & 0x7Fu);
            out[k++] = (uint8_t)(ps->rx_overruns & 0x7Fu);
            for (unsigned i = 0u; i < IK125_NUM_KNOBS; i++) {
                int kv = (int)(ps->knobs[i] * 127.0f + 0.5f);
                if (kv < 0) kv = 0;
                if (kv > 127) kv = 127;
                out[k++] = (uint8_t)kv;
            }
            out[k++] = ik125_panel_diag_override() & 1u;
            out[k++] = 0xF7u;
            usb_midi_send_sysex(out, k);
        } else if (sub == 1u && plen >= 5) {
            uint8_t r = (p[2] >= 127u) ? 255u : (uint8_t)(p[2] << 1);
            uint8_t g = (p[3] >= 127u) ? 255u : (uint8_t)(p[3] << 1);
            uint8_t b = (p[4] >= 127u) ? 255u : (uint8_t)(p[4] << 1);
            ik125_panel_set_diag_override(1u);
            ik125_panel_set_led(p[1], r, g, b);
        } else if (sub == 2u && plen >= 4) {
            char txt[IK125_DISP_CHARS + 1u];
            int n = plen - 3;
            if (n > (int)IK125_DISP_CHARS) n = (int)IK125_DISP_CHARS;
            for (int i = 0; i < n; i++) txt[i] = (char)p[3 + i];
            txt[n] = '\0';
            ik125_panel_set_diag_override(1u);
            ik125_panel_set_display(txt, p[1], p[2]);
        } else if (sub == 3u) {
            ik125_panel_set_diag_override(0u);
        }
#endif
    } else if (cmd == SYSEX_V16_CMD) {
        handle_v16_sysex(p, plen);
    } else if (cmd == 0x7Fu && plen >= 3 && p[0] == 0x53u && p[1] == 0x44u && p[2] == 0x50u) {
        /* REBOOT TO SDP ("SDP"): defer USB detach by 350 ms so WinMM closes cleanly first */
        schedule_reboot(1u);
    } else if (cmd == 0x7Fu && plen >= 3 && p[0] == 0x52u && p[1] == 0x55u && p[2] == 0x4Eu) {
        /* RUN INSTALLED ("RUN", v1.3.41): defer USB detach by 350 ms so WinMM closes cleanly first */
        schedule_reboot(2u);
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
    if (cmd == PROTO_CMD_SLOT_EXT) {
        uint16_t ext_slot = (uint16_t)(((uint16_t)(p[1] & 0x7Fu) << 7) | (p[0] & 0x7Fu));
        uint8_t inner_cmd = p[2] & 0x7Fu;
        const uint8_t *inner_p = p + 3;
        int inner_plen = plen - 3;
        if (inner_cmd == PROTO_CMD_SLOT_EXT || ext_slot >= (uint16_t)DSP_NUM_SLOTS) {
            proto_send_error(cmd, PROTO_ERR_UNKNOWN);
            return;
        }
        uint8_t inner_verdict = proto_gate(inner_cmd, inner_plen, g_proto.role, proto_busy());
        if (inner_verdict == PROTO_GATE_IGNORE) return;
        if (inner_verdict != 0u) {
            proto_send_error(inner_cmd, inner_verdict);
            return;
        }
        int prev_ext = g_ext_slot_override;
        g_ext_slot_override = (int)ext_slot;
        if (!handle_proto_cmd(inner_cmd, inner_p, inner_plen)) handle_sysex_cmd(inner_cmd, inner_p, inner_plen);
        g_ext_slot_override = prev_ext;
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

static void sysex_dispatch_frame(const uint8_t *buf, int len, uint8_t reply_dst) {
    /* Editor, backup and preset commands run from SDRAM. SDP reboot
     * stays here so a failed memory start can still be replaced. */
    if (!cold_code_ready()) {
        if (sysex_is_sdp_reboot(buf, len)) {
            board_reboot_to_sdp();
        } else if (len == 6 && buf[0] == 0xF0u && buf[1] == 0x7Du && buf[2] == 0x4Eu
                   && buf[3] == 0x32u && buf[4] == 0x01u && buf[5] == 0xF7u) {
            /* Minimal OCRAM-only PING reply so the editor can identify a pedal in recovery mode. */
            uint8_t msg[26] = {
                0xF0, 0x7D, 0x4E, 0x32, 0x41,
                FW_VERSION_MAJOR & 0x7Fu, FW_VERSION_MINOR & 0x7Fu,
                0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
                FW_VERSION_PATCH & 0x7Fu,
                g_booted_from_flash & 1u,
                board_info()->id & 0x7Fu,
                FW_BOARD_BUILD & 0x7Fu,
                0xF7
            };
            usb_midi_send_sysex(msg, sizeof(msg));
        }
        return;
    }
    usb_midi_set_tx_dst(reply_dst);
#ifdef TONEX_ONE_PLUS
    g_sysex_rx_src = reply_dst;
    g_proto_cur = (reply_dst == USB_MIDI_DST_BLE) ? &g_proto_ble : &g_proto_usb;
    g_in_sysex_dispatch = 1u;
#endif
    uint8_t mmc = midi_mmc_cmd(buf, len);
    if (mmc) {
        /* An MMC command from the computer (a DAW's transport): the MIDI map, like a
         * Note or CC from the computer (v1.3.47). */
        midi_map_msg_t m;
        midi_map_mmc_msg(mmc, &m);
        dispatch_midi_map(&m);
    } else {
        handle_sysex(buf, len);
    }
#ifdef TONEX_ONE_PLUS
    g_in_sysex_dispatch = 0u;
    g_proto_cur = &g_proto_usb;
#endif
    usb_midi_set_tx_dst(USB_MIDI_DST_ALL);
}

static void sysex_push(uint8_t b) {
    if (b >= 0xF8u) return;
    if (b == 0xF0u) {
        g_in_sysex = 1;
        g_sysex_ovf = 0;
        g_sysex_len = 0;
        g_sysex_buf[g_sysex_len++] = b;
    } else if (g_in_sysex) {
        if (b == 0xF7u) {
            if (!g_sysex_ovf && g_sysex_len < (int)sizeof(g_sysex_buf)) {
                g_sysex_buf[g_sysex_len++] = b;
                sysex_dispatch_frame(g_sysex_buf, g_sysex_len, USB_MIDI_DST_USB);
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

#ifdef TONEX_ONE_PLUS
static void on_ble_sysex(const uint8_t *buf, int len) {
    sysex_dispatch_frame(buf, len, USB_MIDI_DST_BLE);
}
#endif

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
        || param == PARAM_OUT_PHASE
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
    case 27: {
        int s = resolve_slot_arg(val, 0, 0);
        if (s >= 0 && s < DSP_NUM_SLOTS) st->ab_slot_a = (uint8_t)s;
        break;
    }
    case 28: {
        int s = resolve_slot_arg(val, 0, 0);
        if (s >= 0 && s < DSP_NUM_SLOTS) st->ab_slot_b = (uint8_t)s;
        break;
    }
    case 29: st->trails_en     = (val >= 64u) ? 1u : 0u; break;
    case 30: tuner_set_active(val >= 64u ? 1 : 0); send_tuner_sysex(); break;
    case 31: st->tuner_hold_en = (val >= 64u) ? 1u : 0u; break;
    case 32: st->tuner_mute    = (val >= 64u) ? 1u : 0u; break;
    case 33: freeze_set_trigger(val >= 64u ? 1 : 0); break;
    case 34: st->stomp_hold_action = (val >= 64u) ? 1u : 0u; (void)persist_save_header_settings(); break;
    case 35: if (val < FX_NUM_BLOCKS) st->pb_focus = val; break;
    case 36:
        set_kill_dry_global(st, val >= 64u);
        send_fx_state_reply();
        break;
    case 37: case 38: case 39: case 40: case 41: apply_route_param(param, val); break;
    case 42: case 43: apply_out_lim_param(param, val); break;
    case 44: {
        uint8_t lock = param_pedal_lock_from_value(val);
        if (lock != st->pedal_lock) {
            st->pedal_lock = lock;
            (void)persist_save_header_settings();
        }
        break;
    }
    case PARAM_KNOB_PICKUP: {
        uint8_t pk = (val >= 64u) ? 1u : 0u;
        if (pk != st->knob_pickup) {
            st->knob_pickup = pk;
            persist_ext_flags_request_save();
        }
        break;
    }
    case PARAM_INPUT_PAD: {
        uint8_t pad = (val >= 64u) ? 1u : 0u;
        int changed = (pad != st->input_pad);
        if (!dsp_set_input_pad(pad)) {
            g_input_pad_sync_due = 1u;
            g_input_pad_sync_tick = g_ui_tick + 50u;
        } else {
            g_input_pad_sync_due = 0u;
        }
        if (changed) {
            persist_ext_flags_request_save();
        }
        break;
    }
    case PARAM_OUT_PHASE: {
        uint16_t flags = dsp_get_preset_flags(-1);
        uint16_t next = (val >= 64u) ? (uint16_t)(flags | PRESET_V2_FLAG_PHASE_INV)
                                     : (uint16_t)(flags & (uint16_t)~PRESET_V2_FLAG_PHASE_INV);
        if (next != flags) {
            dsp_set_preset_flags(-1, next);
            pedal_ui_flash_led(LED_ALT, 8u);
        }
        break;
    }
    case PARAM_OUT_BAL_MONO: {
        uint8_t bm = (val >= 64u) ? 1u : 0u;
        if (bm != st->out_bal_mono) {
            st->out_bal_mono = bm;
            persist_ext_flags_request_save();
        }
        break;
    }
    case PARAM_OUT_LR_SPLIT: {
        uint8_t sp = (val >= 64u) ? 1u : 0u;
        if (sp != st->out_lr_split) {
            st->out_lr_split = sp;
            persist_ext_flags_request_save();
        }
        break;
    }
    case PARAM_OUT_LEVEL_L: {
        uint8_t lv = val & 0x7Fu;
        if (lv != st->out_level_l_cc) {
            st->out_level_l_cc = lv;
            persist_ext_flags_debounce_save();
        }
        break;
    }
    case PARAM_OUT_LEVEL_R: {
        uint8_t rv = val & 0x7Fu;
        if (rv != st->out_level_r_cc) {
            st->out_level_r_cc = rv;
            persist_ext_flags_debounce_save();
        }
        break;
    }
    default: break;
    }
}

COLD_TEXT static int mapping_state(const midi_map_entry_t *e);

/* arg1 bit of an on/off entry (v1.3.46, MM_ARG1_BY_VALUE in midi_map.h): follow the value (127 / Note On = on,
 * 0 / Note Off = off) instead of flipping on every press, for latching switches. Set by OpenRig per mapping. */
static int mm_by_value(const midi_map_entry_t *e) {
    switch (e->action) {
    case MM_ACT_TOGGLE_BYPASS: case MM_ACT_TOGGLE_TUNER: case MM_ACT_TOGGLE_TRAILS: case MM_ACT_TOGGLE_FX:
    case MM_ACT_TOGGLE_SPLIT: case MM_ACT_TOGGLE_KILL_DRY: case MM_ACT_TOGGLE_AUTOSAVE:
    case MM_ACT_LOOPER_REVERSE: case MM_ACT_LOOPER_HALF: case MM_ACT_TOGGLE_KNOB_LOCK:
    case MM_ACT_TOGGLE_OUT_PHASE:
        return (e->arg1 & MM_ARG1_BY_VALUE) != 0u;
    default:
        return 0;
    }
}

/* The byte of setting `idx` (MM_EX_*) that all Delays, all Reverbs or all Freezes of a preset share, or 0. */
COLD_TEXT static uint8_t *extra_tone_byte(fx_tone_cfg_t *t, uint8_t cat, uint8_t idx) {
    switch (idx) {
    case MM_EX_LOW_CUT:  return (cat == FXCAT_REVERB) ? &t->rev_lo_cc : &t->dly_lo_cc;
    case MM_EX_HIGH_CUT: return (cat == FXCAT_REVERB) ? &t->rev_hi_cc : &t->dly_hi_cc;
    case MM_EX_DUCKING:  return &t->dly_duck_cc;
    case MM_EX_MOTION:   return &t->frz_motion_cc;
    default:             return 0;
    }
}

/* Moves a block's setting besides its four knobs to a controller's `cc` (v1.4.15, #158) */
COLD_TEXT static void set_fx_extra(uint8_t blk, uint8_t idx, uint8_t cc) {
    if (blk >= FX_NUM_BLOCKS) return;
    const dsp_state_t *st = dsp_state();
    const uint8_t model = st->fx[blk].model;
    const int v = pt_extra_value(blk, model, idx, cc);
    if (v < 0) return; /* the type it plays now has no such setting */
    if (idx == MM_EX_OUTPUT_LEVEL && dsp_block_is_multiband_eq(st, blk)) { /* its card's is part of its curve */
        eq_ext_cfg_t eq;
        dsp_get_eq_ext(-1, blk, &eq);
        if (eq.level_cc == (uint8_t)v) return;
        eq.level_cc = (uint8_t)v;
        dsp_set_eq_ext_block(-1, blk, &eq);
        send_fx_state_reply();
    } else if (idx == MM_EX_OUTPUT_LEVEL) {
        if (st->fx_out_vol[blk] == (uint8_t)v) return;
        dsp_set_fx_out_vol(-1, blk, (uint8_t)v);
        send_v16_fx_out_vol_live();
    } else if (idx == MM_EX_INTERVAL) {
        const uint8_t bits = (uint8_t)((st->rev_ext & (uint8_t)~REV_EXT_SHIM_MASK) | (uint8_t)v);
        if (st->rev_ext == bits) return;
        dsp_set_rev_ext(-1, bits);
        send_fx_state_reply();
    } else if (idx < 4u) {
        uint8_t ep[4];
        dsp_get_fx_ext_p(-1, blk, ep);
        if (ep[idx] == (uint8_t)v) return;
        ep[idx] = (uint8_t)v;
        dsp_set_fx_ext_p(-1, blk, ep);
        send_v16_fx_ext_p_live(blk, ep);
    } else {
        fx_tone_cfg_t t = st->fx_tone;
        uint8_t *b = extra_tone_byte(&t, fx_effective_cat(blk, model), idx);
        if (!b || *b == (uint8_t)v) return;
        *b = (uint8_t)v;
        dsp_set_fx_tone(-1, &t);
        send_fx_state_reply();
    }
    controller_edit();
}

/* Only on incoming MIDI: SDRAM code (v1.3.46, room for the Feedbacker in OCRAM) */
COLD_TEXT static void run_midi_mapping(const midi_map_entry_t *e, uint8_t val, int pressed) {
    dsp_state_t *st = dsp_state();
    switch (e->action) {
    case MM_ACT_SET_FX_PARAM:
        dsp_set_fx_param(e->arg0, e->arg1, val);
        controller_edit();
        return;
    case MM_ACT_SET_FX_EXTRA:
        set_fx_extra(e->arg0, e->arg1, val);
        return;
    case MM_ACT_SET_KNOB_CC:
        apply_param(e->arg0, val);
        return;
    case MM_ACT_SET_SPLIT_BLEND:
        st->split.blend_cc = val & 0x7Fu;
        controller_edit();
        return;
    case MM_ACT_FREEZE_TRIGGER:
        if (midi_map_apply_freeze_trigger(e->msg_type, pressed, freeze_set_trigger)) {
            pedal_ui_flash_led(LED_MID, 8u);
        }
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
    case MM_ACT_SELECT_SLOT: {
        uint16_t slot = midi_map_slot_arg(e);
        if (slot < (uint16_t)DSP_NUM_SLOTS) select_slot_and_notify((int)slot);
        return;
    }
    case MM_ACT_TOGGLE_BYPASS:
        st->bypass = st->bypass ? 0u : 1u;
        send_param_report(PARAM_BYPASS, st->bypass ? 127u : 0u);
        PROTO_EACH_TARGET({
            if (g_proto.role == PROTO_ROLE_EDITOR) send_ping_reply();
        });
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
        if (!g_booted_from_flash || flash_owner_is_busy(&g_flash_owner)) return;
        dsp_save_params_to_slot((int)st->active_slot);
        {
            uint32_t prev_draft[DSP_SLOT_MASK_WORDS];
            uint32_t prev_as[DSP_SLOT_MASK_WORDS];
            memcpy(prev_draft, g_draft_bits, sizeof(prev_draft));
            autosave_saved_bits(prev_as);
            draft_clr((int)st->active_slot);
            if (g_midi_from_controller) {
                autosave_note_saved_on_pedal(st->active_slot);
            }
            if (!persist_save_to_flash()) {
                memcpy(g_draft_bits, prev_draft, sizeof(g_draft_bits));
                if (g_midi_from_controller) {
                    autosave_set_saved_bits(prev_as);
                }
            }
        }
        pedal_ui_flash_all(15u);
        return;
    case MM_ACT_TOGGLE_SPLIT:
        st->split.enabled = st->split.enabled ? 0u : 1u;
        controller_edit();
        send_fx_state_reply();
        pedal_ui_flash_led(LED_MID, 10u);
        return;
    case MM_ACT_TOGGLE_KILL_DRY:
        set_kill_dry_global(st, !kill_dry_effective(st));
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
    case MM_ACT_BEAT_ONE:
        fx_beat_one();
        pedal_ui_flash_all(10u);
        return;
    case MM_ACT_TOGGLE_KNOB_LOCK: /* the lights show it (pedal_ui.c) */
        st->pedal_lock = st->pedal_lock ? 0u : 1u;
        send_param_report(PARAM_PEDAL_LOCK, param_pedal_lock_value(st->pedal_lock));
        (void)persist_save_header_settings();
        return;
    case MM_ACT_TOGGLE_OUT_PHASE: {
        uint16_t flags = dsp_get_preset_flags(-1);
        uint16_t next = flags ^ PRESET_V2_FLAG_PHASE_INV;
        dsp_set_preset_flags(-1, next);
        controller_edit();
        send_param_report(PARAM_OUT_PHASE, (next & PRESET_V2_FLAG_PHASE_INV) ? 127u : 0u);
        pedal_ui_flash_led(LED_ALT, 8u);
        return;
    }
    case MM_ACT_SET_BLOCK_TYPE: {
        int r = pt_switch_type(MM_ARG1_BLOCK(e->arg1), e->arg0 & 0x7Fu, 0u, 0);
        if (r == PT_OK) {
            controller_edit();
            pedal_ui_flash_led(LED_MID, 8u);
        }
        type_switch_notify(r);
        return;
    }
    case MM_ACT_SELECT_SCENE:
        if (e->arg0 < st->scene_count && select_scene_and_notify(e->arg0)) {
            pedal_ui_flash_led(LED_ALT, 8u);
        }
        return;
    case MM_ACT_NEXT_SCENE:
        if (st->scene_count > 1u) {
            uint8_t next = (uint8_t)((st->active_scene + 1u) % st->scene_count);
            if (select_scene_and_notify(next)) pedal_ui_flash_led(LED_ALT, 8u);
        }
        return;
    case MM_ACT_PREV_SCENE:
        if (st->scene_count > 1u) {
            uint8_t prev = (uint8_t)((st->active_scene + st->scene_count - 1u) % st->scene_count);
            if (select_scene_and_notify(prev)) pedal_ui_flash_led(LED_ALT, 8u);
        }
        return;
    case MM_ACT_SELECT_SLOT_SCENE: {
        uint16_t slot = midi_map_slot_arg(e);
        if (slot < (uint16_t)DSP_NUM_SLOTS) {
            if (select_slot_scene_and_notify((int)slot, MM_ARG1_SCENE(e->arg1), (int)slot)) {
                pedal_ui_flash_led(LED_ALT, 8u);
            }
        }
        return;
    }
    case MM_ACT_NEXT_BANK:
        select_bank_valid_slot(0, 1);
        return;
    case MM_ACT_PREV_BANK:
        select_bank_valid_slot(0, -1);
        return;
    case MM_ACT_SELECT_BANK:
        if (e->arg0 < (uint8_t)MM_NUM_BANKS) {
            select_bank_valid_slot((int)e->arg0, 0);
        }
        return;
    default:
        return;
    }
}

static midi_press_t g_midi_presses[MIDI_PRESS_MAX]; /* buttons timed for tap / hold (midi_map.h) */

/* origin: 1 = a controller plugged into the pedal (g_midi_from_controller), also for a hold fired later */
COLD_TEXT static void run_midi_mapping_cb(const midi_map_entry_t *e, uint8_t val, int pressed, uint8_t origin, void *ctx) {
    if (ctx && e->action == MM_ACT_SELECT_SLOT) return; /* already handled via bank-select slot */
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
    midi_map_ram_t *mm = g_mm;
    if (!mm || g_midi_map_count == 0u) return;
    uint8_t active_slot = dsp_state()->active_slot;
    if (m->type == MM_TYPE_CC && (m->number == 0u || m->number == 32u)) {
        midi_bank_on_cc(&g_midi_bank, m->channel, m->number, m->value);
    }
    int bank_fired = 0;
    if (m->type == MM_TYPE_PC && g_midi_bank.lsb[m->channel & 0x0Fu] > 0u) {
        uint16_t bank_slot = midi_bank_pc_slot(&g_midi_bank, m->channel, m->number);
        if (bank_slot < (uint16_t)DSP_NUM_SLOTS) {
            int matched = 0;
            uint8_t want = midi_map_has_slot_override(mm->map, mm->scope, g_midi_map_count, m, active_slot)
                               ? active_slot : MM_SCOPE_GLOBAL;
            for (uint16_t i = 0u; i < g_midi_map_count; i++) {
                if (mm->scope[i] == want && midi_map_matches(&mm->map[i], m)
                    && mm->map[i].action == MM_ACT_SELECT_SLOT) {
                    matched = 1;
                    break;
                }
            }
            if (matched) {
                select_slot_and_notify((int)bank_slot);
                bank_fired = 1;
            }
        }
    }
    midi_map_dispatch_scoped(mm->map, mm->scope, g_midi_map_count, active_slot, g_midi_presses, m, g_ui_tick,
                             g_midi_from_controller, run_midi_mapping_cb, bank_fired ? (void *)1 : 0);
}

COLD_TEXT static void midi_press_fire(uint32_t now) {
    midi_map_ram_t *mm = g_mm;
    if (!mm || g_midi_map_count == 0u) return;
    midi_map_tick_scoped(mm->map, mm->scope, g_midi_map_count, dsp_state()->active_slot, g_midi_presses, now,
                         run_midi_mapping_cb, 0);
}

/* 100 Hz: hold mappings of a button down for 0.6 s (v1.3.46), plus stale-slot cleanup. */
static void midi_press_tick(uint32_t now) {
    uint8_t active_slot = dsp_state()->active_slot;
    for (uint8_t k = 0; k < MIDI_PRESS_MAX; k++) {
        if (g_midi_presses[k].used && (!g_midi_presses[k].held || g_midi_presses[k].active_slot != active_slot)) {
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
    case 0x05u: /* SysEx end (1 byte) or single-byte System Real-Time (0xF8..0xFF) */
        if (b0 >= 0xF8u) {
            if (cold_code_ready()) midi_clock_on_rt(b0);
            return;
        }
        sysex_push(b0);
        return;
    case 0x06u: /* SysEx end (2 bytes) */
        sysex_push(b0); sysex_push(b1);
        return;
    case 0x07u: /* SysEx end (3 bytes) */
        sysex_push(b0); sysex_push(b1); sysex_push(b2);
        return;
    case 0x0Fu: /* Single-byte System Real-Time (24-PPQN MIDI Clock 0xF8/0xFA/0xFB/0xFC) */
        if (cold_code_ready()) midi_clock_on_rt(b0);
        return;
    default: { /* Note, CC, Program Change: only what the MIDI map says (midi_map.h) */
        midi_map_msg_t m;
        if (cold_code_ready() && midi_map_decode(cin, b0, b1, b2, &m)) dispatch_midi_map(&m);
        return;
    }
    }
}

/* ── Controller plugged into the pedal (USB host mode, v1.3.0) ── */

#ifndef TONEX_PEDAL_IK129
static uint32_t g_fb_generation;
#endif
#ifdef TONEX_ONE_PLUS_BLE_CENTRAL
static uint32_t g_fb_gen_ble;
#endif

static void controller_feedback_invalidate(void) {
#ifndef TONEX_PEDAL_IK129
    if (g_mm) {
        memset(g_mm->fb_sent, 0xFF, sizeof(g_mm->fb_sent));
#ifdef TONEX_ONE_PLUS_BLE_CENTRAL
        memset(g_mm->fb_sent_ble, 0xFF, sizeof(g_mm->fb_sent_ble));
#endif
    }
#endif
}

#ifndef TONEX_PEDAL_IK129
static void led_confirm(uint8_t color_idx) {
    g_led_override_color  = color_idx;
    g_led_override_ticks  = 50u; /* 500 ms */
    g_led_override_active = 1u;
}
#endif

/* 1 while a controller (USB host or opt-in TONEX ONE+ BLE-MIDI Central) is ready. */
static int controller_ready(void) {
    if (usb_role_is_host() && usb_host_info()->midi_now > 0u) return 1;
#ifdef TONEX_ONE_PLUS_BLE_CENTRAL
    if (cold_code_ready() && bt_cybt_ctrl_connected()) return 1;
#endif
    return 0;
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

COLD_TEXT static void autosave_notify_editors_cold(void) {
    PROTO_EACH_TARGET({
        if (g_proto.role == PROTO_ROLE_EDITOR) send_autosave_state(); /* OpenRig shows the new setting (private 0x62) */
    });
}

static void autosave_apply_and_chase(int enabled) {
    autosave_set_enabled(enabled);
    g_autosave_chase_on = autosave_enabled() ? 1u : 0u;
    g_autosave_chase = (uint8_t)AUTOSAVE_CHASE_TICKS;
    (void)persist_save_header_settings(); /* survives power-off (installed firmware only) */
    if (cold_code_ready()) autosave_notify_editors_cold();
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
    if (flash_owner_is_busy(&g_flash_owner)) {
        autosave_abort_hold();
        return;
    }
    uint32_t prev_draft[DSP_SLOT_MASK_WORDS];
    uint32_t m[DSP_SLOT_MASK_WORDS];
    memcpy(prev_draft, g_draft_bits, sizeof(prev_draft));
    autosave_commit_begin_bits(m);
    for (unsigned i = 0u; i < DSP_SLOT_MASK_WORDS; i++) g_draft_bits[i] &= ~m[i]; /* saved now */
    int ok = persist_save_to_flash();
    if (!ok) memcpy(g_draft_bits, prev_draft, sizeof(g_draft_bits));
    autosave_commit_end(ok);
    if (cold_code_ready()) autosave_notify_editors_cold();
}

/* What a mapping's LED shows: 1 on, 0 off, -1 nothing (momentary or continuous functions).
 * Bypass is "on" while the pedal plays, lit like a stompbox LED. OpenRig's target_is_on()
 * (pod-midi) answers the same when the controller is plugged into the computer. */
COLD_TEXT static int mapping_state(const midi_map_entry_t *e) {
    dsp_state_t *st = dsp_state();
    switch (e->action) {
    case MM_ACT_SELECT_SLOT:   return st->active_slot == midi_map_slot_arg(e);
    case MM_ACT_TOGGLE_BYPASS: return st->bypass == 0u;
    case MM_ACT_TOGGLE_TUNER:  return tuner_state()->active != 0;
    case MM_ACT_TOGGLE_TRAILS: return st->trails_en != 0u;
    case MM_ACT_TOGGLE_FX:     return (e->arg0 < FX_NUM_BLOCKS) ? (st->fx[e->arg0].enabled != 0u) : -1;
    case MM_ACT_SET_STOMP:     return st->stomp_mode == e->arg0;
    case MM_ACT_TOGGLE_SPLIT:  return st->split.enabled != 0u;
    case MM_ACT_FREEZE_TRIGGER: return freeze_is_active();
    case MM_ACT_TOGGLE_KILL_DRY: return kill_dry_effective(st);
    case MM_ACT_LOOPER_TAP:    return looper_loop_on((int)e->arg0);
    case MM_ACT_LOOPER_REVERSE: return looper_mode_on((int)e->arg0, 0) == 2 || (e->arg0 < 3u && looper_mode_on((int)e->arg0, 0));
    case MM_ACT_LOOPER_HALF:    return looper_mode_on((int)e->arg0, 1) == 2 || (e->arg0 < 3u && looper_mode_on((int)e->arg0, 1));
    case MM_ACT_TOGGLE_AUTOSAVE: return autosave_enabled() != 0;
    case MM_ACT_TOGGLE_KNOB_LOCK: return st->pedal_lock != 0u;
    case MM_ACT_TOGGLE_OUT_PHASE: return (st->preset_flags & PRESET_V2_FLAG_PHASE_INV) != 0u;
    case MM_ACT_SET_BLOCK_TYPE: return cold_code_ready() ? pt_plays_type(MM_ARG1_BLOCK(e->arg1), e->arg0) : -1;
    case MM_ACT_SELECT_SCENE:  return (st->active_scene == e->arg0) ? 1 : 0;
    case MM_ACT_SELECT_SLOT_SCENE:
        return (st->active_slot == midi_map_slot_arg(e) && st->active_scene == MM_ARG1_SCENE(e->arg1)) ? 1 : 0;
    case MM_ACT_SELECT_BANK:
        return ((st->active_slot / (uint8_t)MM_BANK_SLOTS) == e->arg0) ? 1 : 0;
    default:                   return -1;
    }
}

#ifndef TONEX_PEDAL_IK129
COLD_TEXT static int fb_find_active_pad(const midi_map_ram_t *mm, const uint8_t *active_bits,
                                        uint16_t start, uint16_t end,
                                        uint8_t type, uint8_t ch, uint8_t num, int need_on) {
    for (uint16_t j = start; j < end; j++) {
        if (!((active_bits[j >> 3] >> (j & 7u)) & 1u)) continue;
        if (mm->map[j].msg_type != type || mm->map[j].number != num
            || midi_map_led_phys_ch(&mm->map[j]) != ch) continue;
        int st = mapping_state(&mm->map[j]);
        if (need_on ? (st > 0) : (st >= 0)) return (int)j;
    }
    return -1;
}

COLD_TEXT static int fb_send_pad(uint8_t type, uint8_t ch, uint8_t num, uint8_t v) {
    return (type == MM_TYPE_NOTE) ? usb_host_midi_send(0x09u, (uint8_t)(0x90u | ch), num, v)
                                  : usb_host_midi_send(0x0Bu, (uint8_t)(0xB0u | ch), num, v);
}

#ifdef TONEX_ONE_PLUS_BLE_CENTRAL
COLD_TEXT static int fb_send_pad_ble(uint8_t type, uint8_t ch, uint8_t num, uint8_t v) {
    uint8_t st_b = (type == MM_TYPE_NOTE) ? (uint8_t)(0x90u | ch) : (uint8_t)(0xB0u | ch);
    uint8_t msg[3] = { st_b, num, v };
    return bt_cybt_ctrl_send_midi(msg, 3);
}
#endif

COLD_TEXT static void fb_sync_transport(const midi_map_ram_t *mm, const uint8_t *active_bits,
                                        uint8_t active_slot, uint16_t count,
                                        uint32_t gen, uint32_t *last_gen, uint8_t *last_slot,
                                        uint8_t *fb_sent,
                                        int (*send_fn)(uint8_t, uint8_t, uint8_t, uint8_t),
                                        unsigned max_msgs) {
    if (gen != *last_gen) {
        *last_gen = gen;
        *last_slot = active_slot;
        memset(fb_sent, 0xFF, MIDI_MAP_V2_MAX);
    }
    unsigned sent = 0u;
    if (*last_slot != active_slot) {
        if (*last_slot < (uint8_t)DSP_NUM_SLOTS) {
            for (uint16_t i = 0u; i < count; i++) {
                if ((mm->scope[i] != *last_slot && mm->scope[i] != MM_SCOPE_GLOBAL)
                    || !(mm->fb[i].flags & MM_FB_SEND)) continue;
                const midi_map_entry_t *e = &mm->map[i];
                if (e->msg_type != MM_TYPE_NOTE && e->msg_type != MM_TYPE_CC) continue;
                if (fb_sent[i] == 0xFFu || fb_sent[i] == mm->fb[i].off) continue;
                uint8_t ch = midi_map_led_phys_ch(e);
                if (fb_find_active_pad(mm, active_bits, 0u, count, e->msg_type, ch, e->number, 0) >= 0) {
                    fb_sent[i] = 0xFFu;
                    continue;
                }
                if (max_msgs > 0u && sent >= max_msgs) return;
                if (!send_fn(e->msg_type, ch, e->number, mm->fb[i].off)) return;
                fb_sent[i] = mm->fb[i].off;
                sent++;
            }
        }
        *last_slot = active_slot;
        memset(fb_sent, 0xFF, MIDI_MAP_V2_MAX);
    }
    for (uint16_t i = 0u; i < count; i++) {
        if (!((active_bits[i >> 3] >> (i & 7u)) & 1u)) continue;
        const midi_map_entry_t *e = &mm->map[i];
        int on = mapping_state(e);
        if (on < 0) continue;
        uint8_t ch = midi_map_led_phys_ch(e);
        if (fb_find_active_pad(mm, active_bits, 0u, i, e->msg_type, ch, e->number, 0) >= 0) continue;
        uint8_t v = on ? mm->fb[i].on : mm->fb[i].off;
        if (!on) {
            int lit_j = fb_find_active_pad(mm, active_bits, (uint16_t)(i + 1u), count, e->msg_type, ch, e->number, 1);
            if (lit_j >= 0) v = mm->fb[lit_j].on;
        }
        if (fb_sent[i] == v) continue;
        if (max_msgs > 0u && sent >= max_msgs) return;
        if (!send_fn(e->msg_type, ch, e->number, v)) return;
        fb_sent[i] = v;
        sent++;
    }
}
#endif

/* 100 Hz: sends a mapping's LED value (its note / CC back, value = colour) whenever it changes,
 * respecting per-preset shadowing, physical-pad deduplication (preferring lit over dark), and
 * turning off orphaned per-preset or newly shadowed Global pads when switching presets. */
COLD_TEXT static void controller_feedback_tick(void) {
#ifdef TONEX_PEDAL_IK129
    return; /* ik129 is USB-B device-only (5-pin DIN MIDI; no USB host controller LED feedback) */
#else
    int usb_up = usb_role_is_host();
#ifdef TONEX_ONE_PLUS_BLE_CENTRAL
    int ble_up = bt_cybt_ctrl_connected();
    if (!usb_up && !ble_up) return;
#else
    if (!usb_up) return;
#endif
    midi_map_ram_t *mm = g_mm;
    if (!mm) return;
    uint8_t active_slot = dsp_state()->active_slot;
    uint16_t count = g_midi_map_count;
    uint8_t active_bits[MIDI_MAP_V2_MAX / 8u];
    memset(active_bits, 0, sizeof(active_bits));
    int has_slot_ovr = 0;
    for (uint16_t i = 0u; i < count; i++) {
        if (mm->scope[i] == active_slot) { has_slot_ovr = 1; break; }
    }
    for (uint16_t i = 0u; i < count; i++) {
        if (!(mm->fb[i].flags & MM_FB_SEND)) continue;
        const midi_map_entry_t *e = &mm->map[i];
        if (e->msg_type != MM_TYPE_NOTE && e->msg_type != MM_TYPE_CC) continue;
        int act = (mm->scope[i] == active_slot)
            || (mm->scope[i] == MM_SCOPE_GLOBAL
                && (!has_slot_ovr
                    || !midi_map_led_overridden(mm->map, mm->scope, count, e->msg_type,
                                                midi_map_led_phys_ch(e), e->number, active_slot)));
        if (act) active_bits[i >> 3] |= (uint8_t)(1u << (i & 7u));
    }
    if (usb_up) {
        fb_sync_transport(mm, active_bits, active_slot, count,
                          usb_host_midi_generation(), &g_fb_generation, &g_fb_last_slot,
                          mm->fb_sent, fb_send_pad, 0u);
    }
#ifdef TONEX_ONE_PLUS_BLE_CENTRAL
    if (ble_up) {
        fb_sync_transport(mm, active_bits, active_slot, count,
                          bt_cybt_ctrl_generation(), &g_fb_gen_ble, &g_fb_last_slot_ble,
                          mm->fb_sent_ble, fb_send_pad_ble, 4u);
    }
#endif
#endif
}

/* ALT held + a controller button: that button now selects the current preset (stored on the pedal,
 * with LED feedback). A button already selecting a preset is moved to the current one; anything else
 * mapped to it stays and keeps running too. */
#ifndef TONEX_PEDAL_IK129
COLD_TEXT static void controller_learn_button(uint8_t type, uint8_t ch, uint8_t num) {
    midi_map_ram_t *mm = midi_map_ram_ensure();
    if (!mm) { led_confirm(2u); return; }
    int added;
    pedal_ui_mark_alt_learned();
    int idx = midi_map_learn_slot_scoped(mm->map, mm->scope, &g_midi_map_count, (uint16_t)MIDI_MAP_V2_MAX,
                                         type, ch, num, dsp_state()->active_slot, &added);
    if (idx < 0) { led_confirm(2u /* red: memory full */); return; }
    if (added) memset(&mm->fb[idx], 0, sizeof(midi_fb_t));
    if (!(mm->fb[idx].flags & MM_FB_SEND)) { mm->fb[idx].on = 127u; mm->fb[idx].off = 0u; }
    mm->fb[idx].flags |= (uint8_t)(MM_FB_SEND | MM_FB_LEARNED);
    (void)persist_save_header_settings(); /* only firmware started from flash writes */
    controller_feedback_invalidate();
    led_confirm(0u /* green */);
}

/* The ALT + button gesture for a channel message. Returns 1 when the message belongs to it (it then
 * does nothing else). */
COLD_TEXT static int controller_learn(uint8_t cin, uint8_t b0, uint8_t b1, uint8_t b2) {
    if (!pedal_ui_alt_held()) return 0;
    uint8_t type;
    if (cin == 0x09u && b2 != 0u)      type = MM_TYPE_NOTE;
    else if (cin == 0x0Bu && b2 >= 64u) type = MM_TYPE_CC;
    else if (cin == 0x0Cu)              type = MM_TYPE_PC;
    else return 1; /* releases and fader moves while ALT is held */
    controller_learn_button(type, b0 & 0x0Fu, b1 & 0x7Fu);
    return 1;
}
#endif

static midi_mmc_rx_t g_controller_mmc; /* MMC commands from a controller plugged into the pedal */

/* Messages from a controller plugged into the pedal: handled exactly like MIDI from the computer
 * (the MIDI map, nothing built in), but channel messages and MMC commands only: a controller never
 * reaches the SysEx command set (saves, firmware, SDP). */
COLD_TEXT static void on_controller_midi_cold(uint8_t cin, uint8_t b0, uint8_t b1, uint8_t b2) {
    if ((cin == 0x0Fu || cin == 0x05u) && b0 >= 0xF8u) {
        midi_clock_on_rt(b0);
        return;
    }
    if (cin >= 0x04u && cin <= 0x07u) { /* SysEx: only MMC transport commands (v1.3.47) */
        uint8_t cmd = midi_mmc_feed(&g_controller_mmc, cin, b0, b1, b2);
        if (!cmd) return;
#ifndef TONEX_PEDAL_IK129
        if (pedal_ui_alt_held()) {
            controller_learn_button(MM_TYPE_MMC, MM_CHANNEL_ANY, cmd);
            return;
        }
#endif
        midi_map_msg_t m;
        midi_map_mmc_msg(cmd, &m);
        g_midi_from_controller = 1u;
        dispatch_midi_map(&m);
        g_midi_from_controller = 0u;
        return;
    }
    if (cin < 0x08u || cin > 0x0Eu) return;
#ifndef TONEX_PEDAL_IK129
    if (controller_learn(cin, b0, b1, b2)) return;
#endif
    g_midi_from_controller = 1u;
    on_midi_rx(cin, b0, b1, b2);
    g_midi_from_controller = 0u;
}

static void on_controller_midi(uint8_t cin, uint8_t b0, uint8_t b1, uint8_t b2) {
    if (cold_code_ready()) on_controller_midi_cold(cin, b0, b1, b2);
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

static __attribute__((noinline)) int pump_audio_if_ready(void) {
    if (codec_rx_available() < (uint32_t)DSP_BLOCK_SIZE) return 0;
    codec_read_48(g_audio_hw_l, g_audio_hw_r);
    dsp_process_hw_block(g_audio_hw_l, g_audio_hw_r, g_audio_dac_l, g_audio_dac_r);
    codec_write_48(g_audio_dac_l, g_audio_dac_r);
    g_audio_blocks++;
    return 1;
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
    (void)sdram_init();
#if defined(TONEX_ONE_PLUS) || defined(TONEX_PEDAL_IK129)
    if (!cold_code_ready()) {
#else
    if (!cold_code_ready() && sdram_ok() && sdram_is_32mb()) {
#endif
        /* Safe OCRAM-only recovery path when SDRAM self-test fails (e.g., 32 MB image RAM-booted
         * onto a 16 MB ToneX One). Never enters .text.cold, codec unmute, flash, or BLE; stays
         * muted and reachable on USB MIDI so the host can reboot back to SDP. */
        usb_dev_init(0, 0, on_midi_rx);
        uint32_t last_cyc = board_cycles();
        uint8_t phase = 0u;
        for (;;) {
            usb_dev_poll();
            board_led_pwm_tick();
            uint32_t now = board_cycles();
            if ((uint32_t)(now - last_cyc) >= (250u * 600000u)) {
                last_cyc = now;
                phase ^= 1u;
                board_led_set(LED_ALT, phase, 0, 0);
            }
        }
    }
    /* The ALT LED's colour order from its fingerprint (v1.3.76, #25), before the first light; an
     * order the user saved replaces it when the persisted header loads below. */
    if (cold_code_ready()) {
        int alt = board_led_detect_alt_order();
        if (alt >= 0) board_led_set_order(3, (uint8_t)alt);
    }

    /* Boot animation: quick cyan sweep across LEDs */
    for (int l = 0; l < 4; l++) {
        board_led_set(l, 0, 1, 1);
        board_delay_ms(45);
        board_led_set(l, 0, 0, 0);
    }

    /* Init NAM A2-Lite DSP engine + QSPI SDRAM scratch buffers first so fixed SDRAM buffers
     * (Freeze, NAM Align Delay, Per-Type store, QSPI verify/pad) reserve their space before
     * looper_init() claims the rest of SDRAM. */
    dsp_init();
    if (cold_code_ready()) {
        qspi_ro_alloc_buffers();
        (void)flash_bk_alloc();
        (void)midi_map_ram_ensure();
    }
    looper_init();

    /* On cold QSPI boot ("FLSH" flag set by boot_stub), load persisted presets via AHB BEFORE
     * codec_init() muxes shared SD_B1_10/11 I2C pins. On RAM boot, run codec_init() FIRST so
     * codec_board_confirmed() gates qspi_ro_init() and a cross-board RAM boot never drives the
     * wrong FlexSPI1 pinmux onto another pedal's pins. */
    int from_flash_boot = (*(const volatile uint32_t *)COLD_FLASH_FLAG_ADDR == COLD_FLASH_FLAG_MAGIC);
    int boot_codec_ok = 1;
    if (!from_flash_boot) codec_init();
    if (from_flash_boot) {
        persist_load_from_flash();
    } else if (codec_board_confirmed()) {
        codec_pause_for_flash();
        persist_load_from_flash();
        codec_restore_i2c_pins();
        codec_resume_after_flash();
#ifdef DSP_RUNTIME_AUDIO_MODE
        if (g_boot_audio_mode != AUDIO_MODE_LOW_LATENCY && cold_code_ready()) {
            if (!codec_set_audio_mode(g_boot_audio_mode)) {
                dsp_audio_mode_set_vars(AUDIO_MODE_LOW_LATENCY);
                dsp_on_audio_mode_change();
                boot_codec_ok = codec_set_audio_mode(AUDIO_MODE_LOW_LATENCY);
            }
        }
#endif
    }
    dsp_set_draft_bits(g_draft_bits);
    autosave_init_bits(g_booted_from_flash, g_boot_autosave_en, g_boot_autosave_bits);

    /* Bring up USB Composite Audio (48kHz stereo full-duplex) + USB MIDI 1.0 first (60 ms detach delay);
     * from then on usb_role switches the port to host mode when a controller is plugged in instead. */
    usb_dev_set_uac2_dsp(dsp_usb2_hooks());
    usb_role_init(dsp_on_usb_audio_rx, dsp_on_usb_audio_tx, on_midi_rx, on_controller_midi);

    /* Init onboard AKM AK4619VN audio codec + SAI1 48 kHz full-duplex (stays muted until below). */
    if (from_flash_boot) codec_init();
    /* Flash writes only on the pedal this build is for (v1.3.74): RAM-booted onto another pedal
     * (e.g. the full-size TONEX Pedal), presets, installs and backups can never touch its flash. */
    if (cold_code_ready()) qspi_ro_allow_writes(codec_board_confirmed());
#ifdef TONEX_ONE_PLUS
    if (codec_board_confirmed() && cold_code_ready() && ext_itcm_ready()) bt_cybt_init();
#endif
    /* The full-size TONEX Pedal's front panel (a no-op in ToneX One builds): its pins are only driven
     * once this build's own codec answered, never on another pedal. */
    if (codec_board_confirmed()) ik125_panel_init();

    /* Apply persisted HP Boost / Input Trim while still muted, then unmute. */
    {
        dsp_state_t *st = dsp_state();
        if (st->hp_boost_cc != 0u) {
            uint8_t steps = (uint8_t)(((uint32_t)st->hp_boost_cc * 24u + 63u) / 127u);
            codec_set_hp_boost_steps(steps);
        }
        if (!dsp_set_input_pad(st->input_pad)) {
            g_input_pad_sync_due = 1u;
            g_input_pad_sync_tick = g_ui_tick + 50u;
        }
        if (st->input_trim_cc != 64u) {
            dsp_set_input_trim_cc(st->input_trim_cc);
        }
    }
    if (codec_board_confirmed() && boot_codec_ok) codec_unmute();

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
        .knob_current_pos             = knob_current_pos,
        .persist_save_header_settings = persist_save_header_settings,
        .controller_ready             = controller_ready,
        .autosave_toggle_on_pedal     = autosave_toggle_on_pedal,
        .autosave_chase_draw          = autosave_chase_draw,
        .send_looper_state            = looper_report_editor,
        .tap_tempo                    = tempo_tap_now,
        .reload_slot_and_notify       = reload_slot_and_notify,
        .ext_ctrl_moved               = ext_ctrl_moved,
        .save_current_slot            = save_current_slot_on_pedal,
        .toggle_kill_dry              = toggle_kill_dry_on_pedal,
        .kill_dry_is_on               = kill_dry_effective,
        .select_scene_and_notify      = select_scene_and_notify,
    };
#ifdef TONEX_PEDAL_IK129
    (void)init_ctrl;
    ik125_panel_ui_init(&ui_host);
#else
    pedal_ui_init(&ui_host, &init_ctrl);
#endif

    uint32_t last_tick_cyc = board_cycles();
    uint32_t tick_count = 0;
    uint8_t  tick_due = 0u; /* a control tick waits for the knobs */

    for (;;) {
        /* Audio-first scheduling: pump any ready audio block before and between non-audio work */
        (void)pump_audio_if_ready();
        usb_role_poll();
        (void)pump_audio_if_ready();
        board_din_midi_poll(on_controller_midi);
#ifdef TONEX_ONE_PLUS_BLE_CENTRAL
        if (cold_code_ready()) bt_cybt_poll(on_ble_sysex, on_midi_rx, on_controller_midi);
#elif defined(TONEX_ONE_PLUS)
        if (cold_code_ready()) bt_cybt_poll(on_ble_sysex, on_midi_rx);
#endif
        ik125_panel_poll();
        board_led_pwm_tick();
        fw_compare_step();

        if (!pump_audio_if_ready()) {
            /* Run a preset-switch background slice only when ample runway remains before the next
             * audio block, or after 2 blocks with healthy TX cushion so switching never starves. */
#ifdef DSP_RUNTIME_AUDIO_MODE
            const int low_lat = DSP_IS_LOW_LATENCY;
            const uint32_t spec_max_rx = low_lat ? 8u : 30u;
            const uint32_t spec_min_tx = (uint32_t)DSP_BLOCK_SIZE / 2u + 2u;
            int bg_ran = 0;
            if (low_lat) {
                const uint32_t bg_max_rx = 5u;
                const uint32_t bg_min_tx = (uint32_t)DSP_BLOCK_SIZE * 2u + 4u;
                if (codec_tx_buffered() >= bg_min_tx &&
                    (codec_rx_available() <= bg_max_rx ||
                     (uint32_t)(g_audio_blocks - g_bg_last_blk) >= 2u)) {
                    g_bg_last_blk = g_audio_blocks;
                    bg_ran = dsp_background_step();
                    (void)pump_audio_if_ready();
                }
            } else {
                bg_ran = dsp_background_step();
                (void)pump_audio_if_ready();
            }
#else
#if DSP_BLOCK_SIZE <= 12
            const uint32_t bg_max_rx   = 5u;
            const uint32_t spec_max_rx = ((uint32_t)DSP_BLOCK_SIZE * 2u) / 3u;
            const uint32_t bg_min_tx   = (uint32_t)DSP_BLOCK_SIZE * 2u + 4u;
#elif DSP_BLOCK_SIZE <= 24
            const uint32_t bg_max_rx   = ((uint32_t)DSP_BLOCK_SIZE * 2u) / 3u;
            const uint32_t spec_max_rx = bg_max_rx;
            /* TX target is 72 frames (1.5 ms, 3 blocks); even at 95% CPU (rx=23)
             * steady-state tx=49 >= 32, so the 2-block fallback remains reachable while
             * keeping +142 us margin above a 75 us slice + 90%-CPU 450 us block. */
            const uint32_t bg_min_tx   = (uint32_t)DSP_BLOCK_SIZE + 8u;
#else
            const uint32_t spec_max_rx = 30u;
#endif
            const uint32_t spec_min_tx = (uint32_t)DSP_BLOCK_SIZE / 2u + 2u;
            int bg_ran = 0;
#if DSP_BLOCK_SIZE <= 24
            if (codec_tx_buffered() >= bg_min_tx &&
                (codec_rx_available() <= bg_max_rx ||
                 (uint32_t)(g_audio_blocks - g_bg_last_blk) >= 2u)) {
                g_bg_last_blk = g_audio_blocks;
                bg_ran = dsp_background_step();
                (void)pump_audio_if_ready();
            }
#else
            /* ToneX One (48-frame block, 144-frame target ring): whenever rx_avail < 48 we have
             * tx_used > 96, so run background switch slices without a 4-block throttle (#143). */
            bg_ran = dsp_background_step();
            (void)pump_audio_if_ready();
#endif
#endif
            if (!bg_ran && g_spec_block != SPEC_OFF && cold_code_ready() && ext_itcm_ready() &&
                !g_pending_reboot && !g_usb_reattach &&
                codec_rx_available() <= spec_max_rx && codec_tx_buffered() >= spec_min_tx &&
                !pump_audio_if_ready()) {
                spectrum_tick(g_ui_tick);
                (void)pump_audio_if_ready();
            }
        }

        /* 100 Hz (every 10 ms = 6,000,000 cycles @ 600 MHz) control & LED update */
        uint32_t now = board_cycles();
        if (!tick_due && (uint32_t)(now - last_tick_cyc) >= 6000000u) {
            last_tick_cyc = now;
            tick_due = 1u;
            board_controls_begin();
        }
        if (tick_due && board_controls_ready(&cur_ctrl)) {
            tick_due = 0u;
            tick_count++;
            g_ui_tick = tick_count;

            midi_press_tick(tick_count);
            if (cold_code_ready()) {
                controller_feedback_tick();
                tempmon_tick(tick_count);
                tempo_tick();
                spectrum_check_timeout(tick_count);
                bt_cybt_tick_100hz();
            }
            (void)pump_audio_if_ready();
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

            if (autosave_tick(st->in_peak, st->out_peak, flash_owner_is_busy(&g_flash_owner))) autosave_write();
            if (g_usb_reattach) usb_reattach_tick(tick_count);
            if (g_pending_reboot && (uint32_t)(tick_count - g_pending_reboot_tick) >= 35u) {
                uint8_t mode = g_pending_reboot;
                g_pending_reboot = 0u;
                usb_midi_flush_tx(50u);
                if (mode == 1u) board_reboot_to_sdp();
                else            board_reboot_to_flash();
            }

#ifdef TONEX_ONE_PLUS
            if (cold_code_ready()) {
                proto_watch_and_tick_cold(
                    tick_count,
                    g_backup_led_mode == 0u && g_pending_reboot == 0u && g_usb_reattach == 0u);
            }
#else
            const usb_stats_t *us = usb_dev_stats();
            proto_session_watch(&g_proto, us->configured, us->bus_resets + us->suspends);
            uint32_t link_up = us->configured;
            if (link_up && g_backup_led_mode == 0u && g_pending_reboot == 0u && g_usb_reattach == 0u) {
                if (g_proto.role == PROTO_ROLE_EDITOR) {
                    /* Meter/tuner SysEx only while the OpenRig app is present (PING within ~4 s).
                     * Otherwise a USB-MIDI host (e.g. CME H4MIDI) sees continuous TX with no listener
                     * and may load the shared bus — GitHub issue #8. */
                    if (usb_midi_tx_idle() && autosave_host_present()) {
                        if (tuner_state()->active) {
                            if ((tick_count & 3u) == 0u) {
                                send_tuner_sysex();  /* 25 fps live Chromatic Tuner pitch telemetry */
                            } else if ((tick_count & 3u) == 2u) {
                                send_meters_sysex(); /* 25 fps staggered meters (Guitar In always; all blocks when unmuted) */
                            }
                        } else if ((tick_count & 3u) == 0u) {
                            send_meters_sysex(); /* 25 fps live Guitar In + ToneX Out meters (yields if busy)! */
                        }
                    }
                } else if (cold_code_ready()) {
                    proto_tick(tick_count); /* any other host: block reports, the streams it asked for */
                }
            }
#endif
            (void)pump_audio_if_ready();
            /* Safety invariant: never leave codec eDMA paused without an active backup/install watchdog. */
            if (g_backup_led_mode == 0u && g_bk_codec_held) {
                backup_release_codec();
            }
            /* Steady DC progress / done LED override during QSPI backup or install */
            if (g_backup_led_mode != 0u) {
                if (g_backup_led_ticks > 0u) {
                    g_backup_led_ticks--;
                    if (g_backup_led_ticks == 0u) {
                        g_backup_led_mode = 0u;
                        backup_release_codec(); /* the editor went quiet mid-backup */
                        (void)flash_owner_release(&g_flash_owner, FLASH_BACKUP);
                        if (flash_owner_get(&g_flash_owner) == FLASH_INSTALL) {
                            g_fw_unlocked = 0u;
                            (void)flash_owner_release(&g_flash_owner, FLASH_INSTALL);
                        }
                    }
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

#ifdef TONEX_PEDAL_IK129
            ik125_panel_ui_tick(&cur_ctrl, tick_count, (g_backup_led_mode != 0u || g_led_override_active) ? 1 : 0);
#else
            pedal_ui_tick(&cur_ctrl, tick_count, (g_backup_led_mode != 0u || g_led_override_active) ? 1 : 0);
#endif
        }
    }
}
