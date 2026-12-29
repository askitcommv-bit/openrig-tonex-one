#include "ik125_panel.h"
#include "exp_pedal_hw.h"
#include "autosave.h"
#include "board.h"
#include "cold.h"
#include "dsp.h"
#include "freeze.h"
#include "fs_opts.h"
#include "ik125_tuner_text.h"
#include "knob_pickup.h"
#include "looper.h"
#include "param_sysex.h"
#include "pedal_fs.h"
#include "preset_store.h"
#include "tuner.h"
#include "../deps/imxrt.h"
#include <stddef.h>
#include <string.h>

#define IK125_RX_RING_SIZE 1024u
#define IK125_RX_RING_MASK (IK125_RX_RING_SIZE - 1u)
#define IK125_TX_RING_SIZE 2048u
#define IK125_TX_RING_MASK (IK125_TX_RING_SIZE - 1u)

#define IK125_NUM_BANKS    50u /* 150 slots = 50 banks of 3 (A/B/C) */

static ik125_panel_state_t g_panel __attribute__((section(".dtcm")));
static ik125_parser_t      g_parser __attribute__((section(".dtcm")));

static uint8_t             g_rx_ring[IK125_RX_RING_SIZE] __attribute__((section(".dtcm")));
static volatile uint32_t   g_rx_wr __attribute__((section(".dtcm")));
static volatile uint32_t   g_rx_rd __attribute__((section(".dtcm")));

static uint8_t             g_tx_ring[IK125_TX_RING_SIZE] __attribute__((section(".dtcm")));
static volatile uint32_t   g_tx_wr __attribute__((section(".dtcm")));
static volatile uint32_t   g_tx_rd __attribute__((section(".dtcm")));

static uint8_t             g_diag_override = 0u;
static uint8_t             g_hw_inited     = 0u;
static uint32_t            g_last_poll_cyc = 0u;

typedef struct {
    uint8_t r, g, b, on_t, off_t;
    int8_t  repeat;
    uint8_t valid;
} ik125_led_cache_t;

static ik125_led_cache_t   g_led_cache[IK125_NUM_LEDS] __attribute__((section(".dtcm")));
static char                g_disp_cache[IK125_DISP_CHARS + 1u] __attribute__((section(".dtcm")));
static uint8_t             g_disp_scroll_cache = 0xFFu;
static uint8_t             g_disp_align_cache  = 0xFFu;

/* Front-panel UI state (driven at 100 Hz from ik125_panel_ui_tick) */
static pedal_ui_host_t     g_host;
static uint8_t             g_ui_inited         = 0u;
static uint8_t             g_knobs_seeded      = 0u;
static uint8_t             g_knob_settle_t     = 0u;
static float               g_prev_knobs[IK125_NUM_KNOBS];
static uint8_t             g_knob_active[IK125_NUM_KNOBS];
static knob_pickup_slot_t  g_pickup[IK125_NUM_KNOBS];
static knob_pickup_ctx_t   g_pickup_ctx;
static knob_map_t          g_last_knobs;
static uint8_t             g_prev_btns[IK125_NUM_BTNS];
static uint16_t            g_btn_hold[IK125_NUM_BTNS];
static uint8_t             g_btn_consumed[IK125_NUM_BTNS];
static uint8_t             g_fs_chord_active   = 0u;
static uint8_t             g_fs_chord_cd       = 0u;
static fs_ik129_pend_t     g_fs_press_pend     = { 0xFFu, 0u };
static uint8_t             g_stomp_freeze_held = 0u;
static uint8_t             g_stomp_flash[PEDAL_FS_COUNT];
static uint8_t             g_prev_hw_fsb       = 0u;

static uint8_t             g_bank              = 0u;
static uint8_t             g_bank_preview      = 0u;
static uint16_t            g_bank_preview_t    = 0u;
static uint8_t             g_last_slot         = 0xFFu;
static uint8_t             g_last_scene        = 0xFFu;
static uint8_t             g_param_idx         = 0u;
/* Knob lock (Pedal Lock, CC 44), as on the ToneX One: with it on, the 5 knobs and the PARAMETER
 * encoder do nothing and the display says LOCKED; footswitches, presets, block browsing and the
 * encoder pushes always work. Set from OpenRig, a mapped MIDI toggle, or here by holding the
 * PARAMETER push (the Pedal's ALT) for 3 s. Every change shows, a locked power-up too. */
#define LOCK_HOLD_TICKS 300u
static uint8_t             g_lock_was          = 0u; /* pedal_lock as last seen */
static uint8_t             g_param_cycled      = 0u; /* this PARAMETER hold already stepped P1..P4 */
static ik125_enc_accel_t   g_param_enc_accel;
static uint16_t            g_edit_ticks        = 0u;
static uint16_t            g_overlay_ticks     = 0u;
static char                g_overlay_txt[IK125_DISP_CHARS + 1u];
static uint8_t             g_boot_text_ticks   = 0u; /* set once at start, counts only while the panel is ready */

/* ── Zero-drop LPUART1 ISR (919,540 baud, priority 0x60 < SAI1 0x20, I-cached OCRAM2) ── */

static void lpuart1_isr(void) {
    uint32_t st = LPUART1_STAT;
    if (st & (LPUART_STAT_OR | LPUART_STAT_FE | LPUART_STAT_NF | LPUART_STAT_PF | LPUART_STAT_IDLE)) {
        if (st & LPUART_STAT_OR) g_panel.rx_overruns++;
        LPUART1_STAT = st & (LPUART_STAT_OR | LPUART_STAT_FE | LPUART_STAT_NF | LPUART_STAT_PF | LPUART_STAT_IDLE);
    }

    while (((LPUART1_WATER >> 24) & 0x7u) != 0u || (LPUART1_STAT & LPUART_STAT_RDRF)) {
        uint8_t b = (uint8_t)(LPUART1_DATA & 0xFFu);
        uint32_t wr = g_rx_wr;
        if ((uint32_t)(wr - g_rx_rd) < IK125_RX_RING_SIZE) {
            g_rx_ring[wr & IK125_RX_RING_MASK] = b;
            g_rx_wr = wr + 1u;
        } else {
            g_panel.rx_overruns++;
        }
        g_panel.rx_bytes++;
    }

    if (LPUART1_CTRL & LPUART_CTRL_TIE) {
        while (g_tx_rd != g_tx_wr && (((LPUART1_WATER >> 8) & 0x7u) < 4u)) {
            uint32_t rd = g_tx_rd;
            LPUART1_DATA = g_tx_ring[rd & IK125_TX_RING_MASK];
            g_tx_rd = rd + 1u;
            g_panel.tx_bytes++;
        }
        if (g_tx_rd == g_tx_wr) {
            LPUART1_CTRL &= ~LPUART_CTRL_TIE;
        }
    }
}

static void ik125_tx_queue(const uint8_t *data, size_t len) {
    if (!g_hw_inited || !data || len == 0u) return;
    __asm__ volatile("cpsid i" ::: "memory");
    uint32_t wr = g_tx_wr;
    uint32_t free_space = IK125_TX_RING_SIZE - (uint32_t)(wr - g_tx_rd);
    if (len <= free_space) {
        for (size_t i = 0u; i < len; i++) {
            g_tx_ring[(wr + i) & IK125_TX_RING_MASK] = data[i];
        }
        g_tx_wr = wr + (uint32_t)len;
        LPUART1_CTRL |= LPUART_CTRL_TIE;
    }
    __asm__ volatile("cpsie i" ::: "memory");
}

void ik125_panel_shutdown(int power_off) {
    g_hw_inited = 0u;
    volatile uint32_t *icer = (volatile uint32_t *)0xE000E180u;
    icer[IRQ_LPUART1 >> 5] = (1u << (IRQ_LPUART1 & 31u));
    LPUART1_CTRL = 0u;
    if (power_off) {
        GPIO2_DR &= ~(1u << 26);
    }
}

const ik125_panel_state_t *ik125_panel_state(void) {
    return &g_panel;
}

uint8_t ik125_panel_diag_override(void) {
    return g_diag_override;
}

/* ── Cold-resident protocol helpers & front-panel UI (runs in SDRAM) ── */

COLD_TEXT static void ik125_invalidate_caches(void) {
    memset(g_led_cache, 0, sizeof(g_led_cache));
    g_disp_scroll_cache = 0xFFu;
    g_disp_align_cache  = 0xFFu;
    g_disp_cache[0]     = '\0';
}

COLD_TEXT static void ik125_send_query_ready(void) {
    uint8_t buf[32];
    size_t n = ik125_build_query_ready(buf, sizeof(buf));
    if (n) ik125_tx_queue(buf, n);
}

COLD_TEXT static void ik125_send_set_ready(uint8_t ready) {
    uint8_t buf[32];
    size_t n = ik125_build_set_ready(buf, sizeof(buf), ready);
    if (n) ik125_tx_queue(buf, n);
}

COLD_TEXT static void ik125_send_query_snapshot(void) {
    uint8_t buf[32];
    size_t n = ik125_build_query_snapshot(buf, sizeof(buf));
    if (n) ik125_tx_queue(buf, n);
}

static void ik125_panel_init_cold(void) {
    memset(&g_panel, 0, sizeof(g_panel));
    ik125_parser_init(&g_parser);
    ik125_invalidate_caches();
    g_rx_wr = g_rx_rd = 0u;
    g_tx_wr = g_tx_rd = 0u;
    g_diag_override = 0u;

    for (unsigned i = 0u; i < IK125_NUM_BTNS; i++) g_panel.btns[i] = 1u;
    g_panel.knobs[IK125_KNOB_GAIN]   = 0.5f;
    g_panel.knobs[IK125_KNOB_BASS]   = 0.5f;
    g_panel.knobs[IK125_KNOB_MID]    = 0.5f;
    g_panel.knobs[IK125_KNOB_TREBLE] = 0.5f;
    g_panel.knobs[IK125_KNOB_VOLUME] = 1.0f;

    /* Assert front-panel ik125 MCU enable (GPIO_B1_10 / GPIO2_IO26 -> Q11/TP79, active-HIGH). */
    IOMUXC_SW_MUX_CTL_PAD_GPIO_B1_10 = 0x15u;
    IOMUXC_SW_PAD_CTL_PAD_GPIO_B1_10 = 0x010B0u;
    GPIO2_DR   |=  (1u << 26);
    GPIO2_GDIR |=  (1u << 26);

    /* Ensure UART_CLK_ROOT = PLL3/6 = 80 MHz (PODF = 0). */
    CCM_CSCDR1 &= ~0x7Fu;

    /* LPUART1 on GPIO_AD_B0_12 (TX -> JP1 S18/FB20) & GPIO_AD_B0_13 (RX <- JP1 S19/FB17). */
    IOMUXC_SW_MUX_CTL_PAD_GPIO_AD_B0_12 = 0x02u;
    IOMUXC_SW_PAD_CTL_PAD_GPIO_AD_B0_12 = 0x010B0u;
    IOMUXC_SW_MUX_CTL_PAD_GPIO_AD_B0_13 = 0x02u;
    IOMUXC_SW_PAD_CTL_PAD_GPIO_AD_B0_13 = 0x070B0u;

    LPUART1_GLOBAL = LPUART_GLOBAL_RST;
    __asm__ volatile("dsb" ::: "memory");
    LPUART1_GLOBAL = 0u;
    __asm__ volatile("dsb" ::: "memory");

    LPUART1_CTRL  = 0u;
    LPUART1_MODIR = 0u;
    /* 80 MHz / ((28 + 1) * 3) = 919,540 baud (-0.223% vs 921,600), 8N1. */
    LPUART1_BAUD  = (28u << 24) | 3u;
    LPUART1_FIFO  = LPUART_FIFO_TXFE | LPUART_FIFO_RXFE | LPUART_FIFO_TXFLUSH | LPUART_FIFO_RXFLUSH;
    LPUART1_WATER = LPUART_WATER_RXWATER(0) | LPUART_WATER_TXWATER(1);
    LPUART1_STAT  = 0xC01FC000u;

    __asm__ volatile("cpsid i" ::: "memory");
    board_irq_attach(IRQ_LPUART1, lpuart1_isr, 0x60u);
    ((volatile uint32_t *)0xE000E280u)[IRQ_LPUART1 >> 5] = (1u << (IRQ_LPUART1 & 31u));
    ((volatile uint32_t *)0xE000E100u)[IRQ_LPUART1 >> 5] = (1u << (IRQ_LPUART1 & 31u));
    LPUART1_CTRL  = LPUART_CTRL_TE | LPUART_CTRL_RE | LPUART_CTRL_RIE | LPUART_CTRL_ORIE;
    __asm__ volatile("cpsie i" ::: "memory");

    g_panel.uart_idx = 1u;
    g_hw_inited      = 1u;
    g_last_poll_cyc  = board_cycles();

    ik125_send_query_ready();
}

COLD_TEXT static void ik125_set_led_blink_cold(uint8_t led_id, uint8_t r, uint8_t g, uint8_t b, uint8_t on_t, uint8_t off_t) {
    if (led_id >= IK125_NUM_LEDS) return;
    int8_t rep = -1;
    ik125_led_cache_t *c = &g_led_cache[led_id];
    if (c->valid && c->r == r && c->g == g && c->b == b &&
        c->on_t == on_t && c->off_t == off_t && c->repeat == rep) {
        return;
    }
    c->r = r; c->g = g; c->b = b; c->on_t = on_t; c->off_t = off_t; c->repeat = rep; c->valid = 1u;
    uint8_t frame[64];
    size_t n = ik125_build_led(frame, sizeof(frame), led_id, r, g, b, on_t, 0u, off_t, 0u, rep);
    if (n) ik125_tx_queue(frame, n);
}

COLD_TEXT static void ik125_set_display_cold(const char *text, uint8_t scroll_mode, uint8_t align) {
    if (!text) text = "";
    char norm[IK125_DISP_CHARS + 1u];
    size_t len = 0u;
    while (text[len] != '\0' && len < IK125_DISP_CHARS) {
        char ch = text[len];
        if (ch >= 'a' && ch <= 'z') ch = (char)(ch - ('a' - 'A'));
        if (ch < 32 || ch > 126) ch = ' ';
        norm[len++] = ch;
    }
    norm[len] = '\0';
    if (g_disp_scroll_cache == scroll_mode && g_disp_align_cache == align &&
        g_disp_cache[len] == '\0' && memcmp(g_disp_cache, norm, len) == 0) {
        return;
    }
    memcpy(g_disp_cache, norm, len + 1u);
    g_disp_scroll_cache = scroll_mode;
    g_disp_align_cache  = align;
    uint8_t frame[160];
    size_t n = ik125_build_display(frame, sizeof(frame), norm, scroll_mode, align);
    if (n) ik125_tx_queue(frame, n);
}

COLD_TEXT static void ik125_set_word_rgb(uint8_t led_l, uint8_t led_r, uint8_t r, uint8_t g, uint8_t b) {
    ik125_set_led_blink_cold(led_l, r, g, b, 0u, 0u);
    ik125_set_led_blink_cold(led_r, r, g, b, 0u, 0u);
}

/* Kept in OCRAM on ik129 alongside ik125_panel_poll_cold to keep Cold staging headroom clean. */
static void ik125_handle_event(const ik125_event_t *ev) {
    switch (ev->type) {
    case IK125_EV_READY:
        if (ev->u8_val == 0u) {
            ik125_invalidate_caches();
            for (unsigned i = 0u; i < IK125_NUM_BTNS; i++) g_panel.btns[i] = 1u;
            if (g_stomp_freeze_held != 0u) {
                g_stomp_freeze_held = 0u;
                freeze_set_trigger(0);
            }
            g_panel.knobs_valid = 0u;
            g_knobs_seeded      = 0u;
            g_knob_settle_t     = 0u;
            ik125_send_set_ready(1u);
            g_panel.ready = 1u;
        } else if (!g_panel.ready) {
            ik125_invalidate_caches();
            g_panel.knobs_valid = 0u;
            g_knobs_seeded      = 0u;
            g_knob_settle_t     = 0u;
            ik125_send_query_snapshot();
            g_panel.ready = 1u;
        }
        break;
    case IK125_EV_KNOB:
        if (ev->id < IK125_NUM_KNOBS) {
            g_panel.knobs[ev->id] = ev->f32_val;
            g_panel.knobs_valid |= (uint8_t)(1u << ev->id);
        }
        break;
    case IK125_EV_ENC:
        if (ev->id < IK125_NUM_ENCS) {
            int32_t acc = (int32_t)g_panel.enc_delta[ev->id] + (int32_t)ev->i8_val;
            if (acc > 32767)  acc = 32767;
            if (acc < -32768) acc = -32768;
            g_panel.enc_delta[ev->id] = (int16_t)acc;
        }
        break;
    case IK125_EV_BTN:
        if (ev->id < IK125_NUM_BTNS) {
            g_panel.btns[ev->id] = ev->u8_val;
        }
        break;
    case IK125_EV_SNAPSHOT:
        for (unsigned i = 0u; i < IK125_NUM_BTNS; i++) g_panel.btns[i] = ev->snap_btns[i];
        for (unsigned i = 0u; i < IK125_NUM_KNOBS; i++) g_panel.knobs[i] = ev->snap_knobs[i];
        g_panel.knobs_valid = 0x1Fu;
        break;
    default:
        break;
    }
}

/* Kept in OCRAM on ik129 (where OCRAM has ~1.8 KB free) to keep Cold staging headroom well above 2 KB. */
static void ik125_panel_poll_cold(void) {
    while (g_rx_rd != g_rx_wr) {
        uint8_t b = g_rx_ring[g_rx_rd & IK125_RX_RING_MASK];
        g_rx_rd++;
        ik125_event_t ev;
        if (ik125_parser_feed(&g_parser, b, &ev)) {
            ik125_handle_event(&ev);
        }
    }
    g_panel.rx_ok      = g_parser.rx_ok;
    g_panel.rx_crc_err = g_parser.rx_crc_err;

    uint32_t now = board_cycles();
    uint32_t interval = g_panel.ready ? 600000000u : 30000000u; /* 1 s keepalive vs 50 ms boot poll */
    if ((uint32_t)(now - g_last_poll_cyc) >= interval) {
        g_last_poll_cyc = now;
        ik125_send_query_ready();
    }
}

/* ── Display & LED formatting helpers ── */

COLD_RODATA static const uint8_t k_palette_rgb[8][3] = {
    {   0u, 255u,   0u }, /* 0: Green  */
    {   0u,  90u, 255u }, /* 1: Blue   */
    { 255u,   0u,   0u }, /* 2: Red    */
    { 255u, 180u,   0u }, /* 3: Yellow */
    {   0u, 220u, 255u }, /* 4: Cyan   */
    { 180u,   0u, 255u }, /* 5: Purple */
    { 255u, 255u, 255u }, /* 6: White  */
    {   0u,   0u,   0u }, /* 7: Off    */
};

COLD_RODATA static const char k_cat_short[16][5] = {
    "FX  ", "GATE", "COMP", "DRV ", "EQ  ", "FILT", "MOD1", "MOD2",
    "PTCH", "DLY ", "REV ", "ACOU", "FRZ ", "DRV2", "FDBK", "EXT "
};
COLD_RODATA static const char k_ext_short[8][5] = {
    "DYNE", "GALC", "CYBR", "LFDL", "LFRV", "RESO", "FBLP", "DBLR"
};
COLD_RODATA static const char k_cat_pfx[16][4] = {
    "FXP", "GAT", "CMP", "DRV", "EQP", "FLT", "M1P", "M2P",
    "PTC", "DLY", "REV", "ACU", "FRZ", "DR2", "FBK", "EXT"
};

COLD_TEXT static const char *block_short_name(const dsp_state_t *st, uint8_t blk) {
    if (blk == FX_NAM1) return "AMP1";
    if (blk == FX_NAM2) return "AMP2";
    if (blk == FX_CAB1) return "CAB1";
    if (blk == FX_CAB2) return "CAB2";
    uint8_t model = st->fx[blk].model;
    uint8_t cat = fx_effective_cat(blk, model);
    uint8_t sub = fx_sub_model(model);
    if (cat == FXCAT_FILTER && sub == FXFLT_RINGMOD) return "RING";
    if (cat == FXCAT_EXT && sub < 8u) return k_ext_short[sub];
    return (cat < 16u) ? k_cat_short[cat] : "FX  ";
}

COLD_TEXT static uint8_t default_param_for_block(const dsp_state_t *st, uint8_t blk) {
    if (blk == FX_NAM1 || blk == FX_NAM2 || blk == FX_CAB1 || blk == FX_CAB2) return 0u;
    uint8_t model = st->fx[blk].model;
    uint8_t cat = fx_effective_cat(blk, model);
    if (cat == FXCAT_MOD) return fx_sub_model(model) < FXMOD_MODERN_STEREO ? 2u : 0u;
    if (cat == FXCAT_DELAY || cat == FXCAT_REVERB || cat == FXCAT_MOD2) return 2u;
    return 0u;
}

COLD_TEXT static void set_overlay(const char *s, uint16_t ticks) {
    size_t n = 0u;
    while (s[n] != '\0' && n < IK125_DISP_CHARS) {
        g_overlay_txt[n] = s[n];
        n++;
    }
    g_overlay_txt[n] = '\0';
    g_overlay_ticks = ticks;
}

static void fmt_knob_0_10(const char *lbl4, float pos, uint16_t ticks) {
    if (pos < 0.0f) pos = 0.0f;
    if (pos > 1.0f) pos = 1.0f;
    int x10 = (int)(pos * 100.0f + 0.5f);
    if (x10 > 100) x10 = 100;
    char buf[9];
    for (int i = 0; i < 4; i++) buf[i] = lbl4[i] ? lbl4[i] : ' ';
    if (x10 >= 100) {
        buf[4] = '1'; buf[5] = '0'; buf[6] = '.'; buf[7] = '0';
    } else {
        buf[4] = ' ';
        buf[5] = (char)('0' + (x10 / 10));
        buf[6] = '.';
        buf[7] = (char)('0' + (x10 % 10));
    }
    buf[8] = '\0';
    set_overlay(buf, ticks);
}

COLD_TEXT static void ik125_block_param_prefix3(const dsp_state_t *st, uint8_t blk, char out3[4]) {
    const char *p = "FXP";
    if (blk == FX_NAM1) p = "A1P";
    else if (blk == FX_NAM2) p = "A2P";
    else if (blk == FX_CAB1) p = "C1P";
    else if (blk == FX_CAB2) p = "C2P";
    else {
        uint8_t model = st->fx[blk].model;
        uint8_t cat = fx_effective_cat(blk, model);
        uint8_t sub = fx_sub_model(model);
        if (cat == FXCAT_FILTER && sub == FXFLT_RINGMOD) p = "RNG";
        else if (cat == FXCAT_EXT && sub < 8u) p = k_ext_short[sub];
        else if (cat < 16u) p = k_cat_pfx[cat];
    }
    out3[0] = p[0];
    out3[1] = p[1];
    out3[2] = p[2];
    out3[3] = '\0';
}

COLD_RODATA static const char k_ik125_ext_lbl[34][4] = {
    "MVOL", "IN  ", "HP  ", "BLND", "XOVR", "LVLA", "LVLB", "PANA", "PANB",
    "LCUT", "HCUT",
    "C1M1", "C1D1", "C1M2", "C1D2", "C1BL", "C1RM",
    "C2M1", "C2D1", "C2M2", "C2D2", "C2BL", "C2RM",
    "EQ01", "EQ02", "EQ03", "EQ04", "EQ05", "EQ06", "EQ07", "EQ08", "EQ09", "EQ10",
    "SCNE"
};

COLD_TEXT static int ik125_target_label(const dsp_state_t *st, knob_target_t t, const char *fallback, char lbl4[5]) {
    if (t.block == KNOB_BLK_EXT && t.pidx < KNOB_EXT_COUNT) {
        memcpy(lbl4, k_ik125_ext_lbl[t.pidx], 4u);
        lbl4[4] = '\0';
        return (t.pidx == 1u) ? 1 : ((t.pidx == 33u) ? 2 : 0);
    }
    if (t.block < FX_NUM_BLOCKS && t.pidx < 4u) {
        char pfx[4];
        ik125_block_param_prefix3(st, t.block, pfx);
        lbl4[0] = pfx[0];
        lbl4[1] = pfx[1];
        lbl4[2] = pfx[2];
        lbl4[3] = (char)('1' + t.pidx);
        lbl4[4] = '\0';
        return 0;
    }
    memcpy(lbl4, fallback, 5u);
    return 0;
}

COLD_TEXT static int ik125_knob_label(const dsp_state_t *st, uint8_t ui_knob, char lbl4[5]) {
    if (st->stomp_mode == 4u) {
        if (ui_knob == 3u && st->alt_layer) {
            memcpy(lbl4, "MVOL", 5u);
            return 0;
        }
        knob_target_t pb = { (st->pb_focus < FX_NUM_BLOCKS) ? st->pb_focus : FX_DRIVE, ui_knob & 3u };
        return ik125_target_label(st, pb, "MVOL", lbl4);
    }
    COLD_RODATA static const char k_main_lbl[4][5] = { "BASS", "MID ", "TREB", "MVOL" };
    COLD_RODATA static const char k_alt_lbl[4][5]  = { "GATE", "COMP", "REV ", "MVOL" };
    knob_target_t t = knob_map_get(&st->knobs, st->alt_layer ? 1u : 0u, ui_knob);
    return ik125_target_label(st, t, st->alt_layer ? k_alt_lbl[ui_knob & 3u] : k_main_lbl[ui_knob & 3u], lbl4);
}

static int ik125_ext_ctrl_label(const dsp_state_t *st, char lbl4[5]) {
    return ik125_target_label(st, dsp_ext_ctrl_target(st), "MVOL", lbl4);
}

COLD_TEXT static void fmt_scene_overlay(uint8_t active_scene) {
    const char *sn = dsp_active_scene_name();
    char buf[18];
    uint8_t snum = (uint8_t)((active_scene & 3u) + 1u);
    while (sn && *sn == ' ') sn++;
    if (sn && *sn != '\0') {
        buf[0] = 'S';
        buf[1] = (char)('0' + snum);
        buf[2] = ' ';
        size_t p = 3u;
        while (*sn && p < 14u) buf[p++] = *sn++;
        while (p > 3u && buf[p - 1u] == ' ') p--;
        buf[p] = '\0';
    } else {
        memcpy(buf, "SCENE 1 ", 9u);
        buf[6] = (char)('0' + snum);
    }
    set_overlay(buf, 150u);
}

static void fmt_trim_db(uint8_t cc, uint16_t ticks) {
    char sign = '+';
    int db10 = knob_trim_cc_to_db10(cc, &sign);
    char buf[9];
    buf[0] = 'I'; buf[1] = 'N'; buf[2] = ' ';
    buf[3] = sign;
    int whole = db10 / 10;
    int frac  = db10 % 10;
    if (whole >= 10) {
        buf[4] = (char)('0' + (whole / 10));
        buf[5] = (char)('0' + (whole % 10));
        buf[6] = '.';
        buf[7] = (char)('0' + frac);
    } else {
        buf[4] = ' ';
        buf[5] = (char)('0' + whole);
        buf[6] = '.';
        buf[7] = (char)('0' + frac);
    }
    buf[8] = '\0';
    set_overlay(buf, ticks);
}

static void fmt_knob_display(int fmt_k, const char *lbl4, const dsp_state_t *st, float pos, uint8_t v) {
    if (fmt_k == 2) {
        fmt_scene_overlay(st->active_scene);
    } else if (fmt_k == 1) {
        fmt_trim_db(v, 150u);
    } else {
        fmt_knob_0_10(lbl4, pos, 150u);
    }
}

COLD_TEXT static void fmt_block_state(const dsp_state_t *st, uint8_t blk, uint16_t ticks) {
    const char *nm = block_short_name(st, blk);
    int on = st->fx[blk].enabled ? 1 : 0;
    char buf[9];
    for (int i = 0; i < 4; i++) buf[i] = nm[i];
    buf[4] = ' ';
    if (on) { buf[5] = 'O'; buf[6] = 'N'; buf[7] = ' '; }
    else    { buf[5] = 'O'; buf[6] = 'F'; buf[7] = 'F'; }
    buf[8] = '\0';
    set_overlay(buf, ticks);
}

COLD_TEXT static void fmt_block_param(const dsp_state_t *st, uint8_t blk, uint8_t pidx, uint16_t ticks) {
    const char *nm = block_short_name(st, blk);
    int pct = (int)ik125_param_pct_from_cc(st->fx[blk].p[pidx & 3u]);
    char buf[9];
    buf[0] = nm[0]; buf[1] = nm[1]; buf[2] = nm[2];
    buf[3] = 'P';
    buf[4] = (char)('1' + (pidx & 3u));
    if (pct >= 100) {
        buf[5] = '1'; buf[6] = '0'; buf[7] = '0';
    } else {
        buf[5] = ' ';
        buf[6] = (pct >= 10) ? (char)('0' + (pct / 10)) : ' ';
        buf[7] = (char)('0' + (pct % 10));
    }
    buf[8] = '\0';
    set_overlay(buf, ticks);
}

COLD_TEXT static void fmt_bank_label(uint8_t bank, uint16_t ticks) {
    uint8_t bnum = (uint8_t)(bank + 1u);
    if (bnum > IK125_NUM_BANKS) bnum = (uint8_t)IK125_NUM_BANKS;
    char buf[9];
    buf[0] = 'B'; buf[1] = 'A'; buf[2] = 'N'; buf[3] = 'K';
    buf[4] = ' ';
    buf[5] = (char)('0' + (bnum / 10u));
    buf[6] = (char)('0' + (bnum % 10u));
    buf[7] = ' ';
    buf[8] = '\0';
    set_overlay(buf, ticks);
}

COLD_TEXT static int knob_moved_ik129(float cur, float *prev, uint8_t *active_ticks) {
    if (*active_ticks > 0u) (*active_ticks)--;
    float th = (*active_ticks > 0u) ? 0.0025f : 0.012f;
    float d  = cur - *prev;
    if (d < 0.0f) d = -d;
    int hit_end = ((cur <= 0.001f && *prev > 0.001f) || (cur >= 0.999f && *prev < 0.999f));
    if (d > th || hit_end) {
        *prev = cur;
        *active_ticks = 60u;
        return 1;
    }
    return 0;
}

COLD_TEXT static int bank_has_valid_slot(uint8_t bank) {
    for (uint8_t i = 0u; i < 3u; i++) {
        int slot = (int)bank * 3 + (int)i;
        if (slot < DSP_NUM_SLOTS && dsp_slot_is_valid(slot)) return 1;
    }
    return 0;
}

COLD_TEXT static void step_bank(int dir) {
    uint8_t cur = g_bank_preview ? g_bank : (uint8_t)(dsp_state()->active_slot / 3u);
    for (uint8_t s = 1u; s <= IK125_NUM_BANKS; s++) {
        uint8_t cand = (uint8_t)((cur + IK125_NUM_BANKS + (uint8_t)(dir > 0 ? s : (IK125_NUM_BANKS - s))) % IK125_NUM_BANKS);
        if (bank_has_valid_slot(cand)) {
            g_bank = cand;
            g_bank_preview = 1u;
            g_bank_preview_t = 500u;
            fmt_bank_label(cand, 500u);
            return;
        }
    }
}

COLD_TEXT static void toggle_bypass(dsp_state_t *st) {
    st->bypass ^= 1u;
    g_host.send_param_report(PARAM_BYPASS, st->bypass ? 127u : 0u);
    set_overlay(st->bypass ? " BYPASS " : " ACTIVE ", 120u);
}

COLD_TEXT static void set_tuner_on(int on) {
    tuner_set_active(on);
    g_host.send_param_report(PARAM_TUNER, on ? 127u : 0u);
    if (on) g_host.send_tuner_sysex();
}

COLD_TEXT static void ik125_activate_fs(dsp_state_t *st, uint8_t idx) {
    uint8_t target_bank = g_bank_preview ? g_bank : (uint8_t)(st->active_slot / 3u);
    uint8_t slot = (uint8_t)(target_bank * 3u + idx);
    if (slot < DSP_NUM_SLOTS && dsp_slot_is_valid((int)slot)) {
        if (slot == st->active_slot) {
            int was_preview = (g_bank_preview != 0u);
            g_bank_preview = 0u;
            g_bank_preview_t = 0u;
            if (was_preview && fs_active_action_sanitize(st->fs_active_action) != FS_ACTIVE_RELOAD) {
                g_overlay_ticks = 0u;
                return;
            }
            int dec = fs_ik129_active_decision(st->fs_active_action, st->bypass);
            if (dec == FS_ACTIVE_DEC_TOGGLE_BYPASS || dec == FS_ACTIVE_DEC_UNBYPASS) {
                toggle_bypass(st);
            } else if (dec == FS_ACTIVE_DEC_RELOAD) {
                g_edit_ticks = 0u;
                g_param_enc_accel.valid = 0u;
                knob_pickup_unlatch_all(g_pickup, IK125_NUM_KNOBS);
                if (g_host.reload_slot_and_notify) g_host.reload_slot_and_notify((int)slot);
                else g_host.select_slot_and_notify((int)slot);
                set_overlay("RELOAD  ", 80u);
            }
        } else {
            g_bank_preview = 0u;
            g_bank_preview_t = 0u;
            g_host.select_slot_and_notify((int)slot);
        }
    } else {
        set_overlay(" EMPTY  ", 100u);
    }
}

static void ik125_panel_ui_init_cold(const pedal_ui_host_t *host) {
    g_host = *host;
    g_ui_inited      = 1u;
    g_knobs_seeded   = 0u;
    g_knob_settle_t  = 0u;
    g_bank           = 0u;
    g_bank_preview   = 0u;
    g_bank_preview_t = 0u;
    g_last_slot      = 0xFFu;
    g_last_scene     = 0xFFu;
    g_param_idx      = 0u;
    g_param_enc_accel.last_tick = 0u;
    g_param_enc_accel.last_dir  = 0;
    g_param_enc_accel.valid     = 0u;
    g_edit_ticks     = 0u;
    g_overlay_ticks  = 0u;
    g_boot_text_ticks = IK125_BOOT_TEXT_TICKS;
    g_fs_chord_active = 0u;
    g_fs_chord_cd     = 0u;
    fs_ik129_pend_reset(&g_fs_press_pend);
    g_stomp_freeze_held = 0u;
    for (unsigned i = 0u; i < PEDAL_FS_COUNT; i++) g_stomp_flash[i] = 0u;
    g_prev_hw_fsb    = 0u;
    for (unsigned i = 0u; i < IK125_NUM_KNOBS; i++) {
        g_prev_knobs[i]  = 0.5f;
        g_knob_active[i] = 0u;
    }
    memset(g_pickup, 0, sizeof(g_pickup));
    memset(&g_pickup_ctx, 0, sizeof(g_pickup_ctx));
    memset(&g_last_knobs, 0, sizeof(g_last_knobs));
    for (unsigned i = 0u; i < IK125_NUM_BTNS; i++) {
        g_prev_btns[i]    = 1u;
        g_btn_hold[i]     = 0u;
        g_btn_consumed[i] = 0u;
    }
}

static void ik125_stomp_block_rgb(const dsp_state_t *st, uint8_t blk,
                                  uint8_t *r, uint8_t *g, uint8_t *b) {
    if (blk == FX_NAM1)      { *r = 0u;   *g = 110u; *b = 255u; return; }
    if (blk == FX_NAM2)      { *r = 255u; *g = 110u; *b = 0u;   return; }
    if (blk == FX_CAB1 || blk == FX_CAB2) { *r = 0u; *g = 180u; *b = 255u; return; }
    uint8_t model = st->fx[blk].model;
    uint8_t cat = fx_effective_cat(blk, model);
    switch (cat) {
    case FXCAT_GATE:
    case FXCAT_COMP:     *r = 160u; *g = 230u; *b = 0u;   break;
    case FXCAT_DRIVE:
    case FXCAT_DRIVE2:   *r = 255u; *g = 70u;  *b = 0u;   break;
    case FXCAT_EQ:       *r = 180u; *g = 220u; *b = 255u; break;
    case FXCAT_FILTER:
    case FXCAT_PITCH:    *r = 180u; *g = 0u;   *b = 255u; break;
    case FXCAT_MOD:
    case FXCAT_MOD2:     *r = 255u; *g = 0u;   *b = 180u; break;
    case FXCAT_DELAY:    *r = 0u;   *g = 255u; *b = 60u;  break;
    case FXCAT_REVERB:   *r = 0u;   *g = 210u; *b = 255u; break;
    case FXCAT_FREEZE:   *r = 100u; *g = 240u; *b = 255u; break;
    case FXCAT_EXT:
        switch (fx_sub_model(model)) {
        case FXEXT_DYNEQ:       *r = 180u; *g = 220u; *b = 255u; break;
        case FXEXT_LOFI_DELAY:  *r = 0u;   *g = 255u; *b = 60u;  break;
        case FXEXT_AW_GALACTIC:
        case FXEXT_AW_CYBERCITY:
        case FXEXT_LOFI_REVERB: *r = 0u;   *g = 210u; *b = 255u; break;
        default:                *r = 0u;   *g = 255u; *b = 140u; break;
        }
        break;
    default:             *r = 0u;   *g = 255u; *b = 80u;  break;
    }
}

COLD_TEXT static void ik125_run_fs_action(dsp_state_t *st, uint8_t act, uint8_t arg, uint8_t slot_bit) {
    switch (act) {
    case PEDAL_FS_TOGGLE_BLOCK:
        if (arg < FX_NUM_BLOCKS) {
            autosave_note_edit(st->active_slot);
            dsp_set_fx_enable(arg, st->fx[arg].enabled ? 0u : 1u);
            g_host.send_fx_state_reply();
            fmt_block_state(st, arg, 120u);
        }
        break;
    case PEDAL_FS_BYPASS:
        toggle_bypass(st);
        break;
    case PEDAL_FS_TUNER:
        set_tuner_on(!tuner_state()->active);
        break;
    case PEDAL_FS_TRAILS:
        st->trails_en = st->trails_en ? 0u : 1u;
        g_host.send_param_report(PARAM_TRAILS, st->trails_en ? 127u : 0u);
        (void)g_host.persist_save_header_settings();
        set_overlay(st->trails_en ? "TRL  ON " : "TRL OFF ", 120u);
        break;
    case PEDAL_FS_TAP_TEMPO:
        if (g_host.tap_tempo) g_host.tap_tempo();
        if (slot_bit < PEDAL_FS_COUNT) g_stomp_flash[slot_bit] = 15u;
        {
            uint16_t bpm = (uint16_t)((st->bpm_x10 + 5u) / 10u);
            if (bpm > 999u) bpm = 999u;
            char tb[9] = {
                'T', 'A', 'P', ' ',
                (bpm >= 100u) ? (char)('0' + (bpm / 100u)) : ' ',
                (bpm >= 10u) ? (char)('0' + ((bpm / 10u) % 10u)) : ' ',
                (char)('0' + (bpm % 10u)), ' ', '\0'
            };
            set_overlay(tb, 120u);
        }
        break;
    case PEDAL_FS_FREEZE:
        g_stomp_freeze_held |= (uint8_t)(1u << slot_bit);
        freeze_set_trigger(1);
        set_overlay(" FREEZE ", 120u);
        break;
    case PEDAL_FS_SPLIT:
        st->split.enabled = st->split.enabled ? 0u : 1u;
        autosave_note_edit(st->active_slot);
        g_host.send_fx_state_reply();
        set_overlay(st->split.enabled ? "SPLT ON " : "SPLT OFF", 120u);
        break;
    case PEDAL_FS_KILL_DRY: {
        int on = g_host.toggle_kill_dry ? g_host.toggle_kill_dry(st) : 0;
        set_overlay(on ? "KDRY ON " : "KDRY OFF", 120u);
        break;
    }
    case PEDAL_FS_OUT_PHASE: {
        uint16_t flags = dsp_get_preset_flags(-1);
        uint16_t next = flags ^ PRESET_V2_FLAG_PHASE_INV;
        dsp_set_preset_flags(-1, next);
        autosave_note_edit(st->active_slot);
        g_host.send_param_report(PARAM_OUT_PHASE, (next & PRESET_V2_FLAG_PHASE_INV) ? 127u : 0u);
        set_overlay((next & PRESET_V2_FLAG_PHASE_INV) ? "PHAS INV" : "PHAS NRM", 120u);
        break;
    }
    case PEDAL_FS_PREV_PRESET:
        if (slot_bit < PEDAL_FS_COUNT) g_stomp_flash[slot_bit] = 15u;
        g_host.select_prev_valid_slot();
        break;
    case PEDAL_FS_NEXT_PRESET:
        if (slot_bit < PEDAL_FS_COUNT) g_stomp_flash[slot_bit] = 15u;
        g_host.select_next_valid_slot();
        break;
    case PEDAL_FS_SAVE: {
        if (slot_bit < PEDAL_FS_COUNT) g_stomp_flash[slot_bit] = 15u;
        int ok = g_host.save_current_slot ? g_host.save_current_slot() : 0;
        set_overlay(ok ? " SAVED  " : "SAVE ERR", 120u);
        break;
    }
    case PEDAL_FS_SCENE:
        if (arg < st->scene_count && g_host.select_scene_and_notify) {
            (void)g_host.select_scene_and_notify(arg);
        }
        break;
    case PEDAL_FS_NEXT_SCENE:
        if (st->scene_count > 1u && g_host.select_scene_and_notify) {
            uint8_t next = (uint8_t)((st->active_scene + 1u) % st->scene_count);
            if (slot_bit < PEDAL_FS_COUNT) g_stomp_flash[slot_bit] = 15u;
            (void)g_host.select_scene_and_notify(next);
        }
        break;
    case PEDAL_FS_PREV_SCENE:
        if (st->scene_count > 1u && g_host.select_scene_and_notify) {
            uint8_t prev = (uint8_t)((st->active_scene + st->scene_count - 1u) % st->scene_count);
            if (slot_bit < PEDAL_FS_COUNT) g_stomp_flash[slot_bit] = 15u;
            (void)g_host.select_scene_and_notify(prev);
        }
        break;
    default:
        break;
    }
}

static void ik125_poll_ext_ctrl(dsp_state_t *st) {
    float exp_pos = 0.0f;
    uint8_t sw_press = 0u, sw_rel = 0u;
    if (exp_pedal_hw_poll_ex(st->ext_ctrl_mode, &exp_pos, &sw_press, &sw_rel) && g_host.ext_ctrl_moved) {
        g_host.ext_ctrl_moved(st, exp_pos);
        if (g_panel.ready) {
            char lbl4[5];
            int fmt_k = ik125_ext_ctrl_label(st, lbl4);
            uint8_t ev = (uint8_t)(exp_pos * 127.0f + 0.5f);
            if (ev > 127u) ev = 127u;
            fmt_knob_display(fmt_k, lbl4, st, exp_pos, ev);
        }
    }
    if (sw_press != 0u) {
        ext_fs_cfg_t efs;
        dsp_ext_fs_cfg(st, &efs);
        int is_latch = (st->ext_ctrl_mode == EXT_JACK_SW1_LATCH || st->ext_ctrl_mode == EXT_JACK_SW2_LATCH);
        for (uint8_t ch = 0u; ch < EXT_FS_COUNT; ch++) {
            if (sw_press & (uint8_t)(1u << ch)) {
                uint8_t fbit = (uint8_t)(1u << (PEDAL_FS_COUNT + ch));
                if (is_latch && efs.act[ch] == PEDAL_FS_FREEZE && (g_stomp_freeze_held & fbit)) {
                    g_stomp_freeze_held &= (uint8_t)~fbit;
                    if (g_stomp_freeze_held == 0u) freeze_set_trigger(0);
                    set_overlay("FRZ OFF ", 100u);
                    continue;
                }
                ik125_run_fs_action(st, efs.act[ch], efs.arg[ch], (uint8_t)(PEDAL_FS_COUNT + ch));
            }
        }
    }
    if (sw_rel != 0u) {
        for (uint8_t ch = 0u; ch < EXT_FS_COUNT; ch++) {
            uint8_t fbit = (uint8_t)(1u << (PEDAL_FS_COUNT + ch));
            if ((sw_rel & (uint8_t)(1u << ch)) && (g_stomp_freeze_held & fbit)) {
                g_stomp_freeze_held &= (uint8_t)~fbit;
                if (g_stomp_freeze_held == 0u) freeze_set_trigger(0);
            }
        }
    }
}

static void ik125_stomp_fs_press(dsp_state_t *st, uint8_t idx) {
    if (idx >= PEDAL_FS_COUNT) return;
    pedal_fs_cfg_t cfg;
    dsp_pedal_fs_cfg(st, &cfg);
    ik125_run_fs_action(st, cfg.act[idx], cfg.arg[idx], idx);
}

/* Kept in OCRAM (non-COLD_TEXT) on ik129 where OCRAM has >10 KB free (no USB host stack),
 * reclaiming ~6.5 KB of Cold staging headroom with zero effect on ToneX One / ONE+. */
static void update_leds_and_display(dsp_state_t *st, uint32_t tick_count, int skip_leds) {
    if (!g_panel.ready || g_diag_override) return;

    const tuner_state_t *ts = tuner_state();
    uint8_t active_bank = g_bank_preview ? g_bank : (uint8_t)(st->active_slot / 3u);

    if (!skip_leds) {
        if (ts->active) {
            uint8_t r0 = 0u, g0 = 0u, b0 = 0u;
            uint8_t r1 = 0u, g1 = 0u, b1 = 0u;
            uint8_t r2 = 0u, g2 = 0u, b2 = 0u;
            if (ts->locked) {
                int c = (int)ts->cents;
                if (c >= -4 && c <= 4) {
                    g1 = 255u;
                } else if (c < -4 && c >= -15) {
                    r0 = 255u; g0 = 160u; g1 = 180u;
                } else if (c < -15) {
                    r0 = 255u;
                } else if (c > 4 && c <= 15) {
                    g1 = 180u; r2 = 255u; g2 = 160u;
                } else {
                    r2 = 255u;
                }
            } else {
                uint8_t pulse = (uint8_t)(((tick_count & 31u) < 16u) ? (tick_count & 15u) : (31u - (tick_count & 31u)));
                g1 = (uint8_t)(20u + pulse * 8u);
                b1 = (uint8_t)(20u + pulse * 8u);
            }
            ik125_set_led_blink_cold(IK125_LED_FS_A, r0, g0, b0, 0u, 0u);
            ik125_set_led_blink_cold(IK125_LED_FS_B, r1, g1, b1, 0u, 0u);
            ik125_set_led_blink_cold(IK125_LED_FS_C, r2, g2, b2, 0u, 0u);
        } else if (st->stomp_mode == 3u) {
            uint8_t blink = (uint8_t)(((tick_count / 12u) & 1u) != 0u);
            for (uint8_t i = 0u; i < 3u; i++) {
                uint8_t btn_id = (uint8_t)(IK125_BTN_FS_A + i);
                if (g_btn_hold[btn_id] >= 60u && !g_btn_consumed[btn_id]) {
                    ik125_set_led_blink_cold(i, blink ? 255u : 0u, 0u, 0u, 0u, 0u);
                } else if (looper_loop_on((int)i)) {
                    ik125_set_led_blink_cold(i, 0u, 255u, 60u, 0u, 0u);
                } else {
                    ik125_set_led_blink_cold(i, 20u, 20u, 28u, 0u, 0u);
                }
            }
        } else if (st->stomp_mode == 1u) {
            pedal_fs_cfg_t pfs;
            dsp_pedal_fs_cfg(st, &pfs);
            uint8_t blink = (uint8_t)(((tick_count / 18u) & 1u) != 0u);
            for (uint8_t i = 0u; i < PEDAL_FS_COUNT; i++) {
                uint8_t act = pfs.act[i];
                uint8_t arg = pfs.arg[i];
                uint8_t r = 0u, g = 0u, b = 0u;
                switch (act) {
                case PEDAL_FS_TOGGLE_BLOCK:
                    if (arg < FX_NUM_BLOCKS) {
                        ik125_stomp_block_rgb(st, arg, &r, &g, &b);
                        if (!st->fx[arg].enabled) {
                            r = (uint8_t)(r >> 4);
                            g = (uint8_t)(g >> 4);
                            b = (uint8_t)(b >> 4);
                        }
                    }
                    break;
                case PEDAL_FS_BYPASS:
                    if (st->bypass) { r = blink ? 255u : 24u; }
                    else            { g = 22u; }
                    break;
                case PEDAL_FS_TUNER:
                    r = 14u; g = 14u; b = 18u;
                    break;
                case PEDAL_FS_TRAILS:
                    if (st->trails_en) { g = 220u; b = 180u; }
                    else               { g = 14u;  b = 12u; }
                    break;
                case PEDAL_FS_TAP_TEMPO:
                    if (g_stomp_flash[i] > 0u) { r = 255u; g = 255u; b = 255u; }
                    else                       { r = 24u;  g = 16u;  b = 0u; }
                    break;
                case PEDAL_FS_FREEZE:
                    if (freeze_is_active() || (g_stomp_freeze_held & (1u << i))) {
                        r = 100u; g = 240u; b = 255u;
                    } else {
                        r = 6u; g = 15u; b = 18u;
                    }
                    break;
                case PEDAL_FS_SPLIT:
                    if (st->split.enabled) { r = 190u; g = 60u; b = 255u; }
                    else                   { r = 12u;  g = 4u;  b = 16u; }
                    break;
                case PEDAL_FS_KILL_DRY:
                    if (g_host.kill_dry_is_on && g_host.kill_dry_is_on(st)) {
                        r = 255u; g = 200u; b = 0u;
                    } else {
                        r = 16u; g = 12u; b = 0u;
                    }
                    break;
                case PEDAL_FS_OUT_PHASE:
                    if ((st->preset_flags & PRESET_V2_FLAG_PHASE_INV) != 0u) {
                        r = 255u; g = 60u; b = 40u;
                    } else {
                        r = 16u; g = 4u; b = 3u;
                    }
                    break;
                case PEDAL_FS_PREV_PRESET:
                case PEDAL_FS_NEXT_PRESET:
                    if (g_stomp_flash[i] > 0u) { r = 0u; g = 220u; b = 255u; }
                    else                       { r = 4u; g = 12u;  b = 24u; }
                    break;
                case PEDAL_FS_SAVE:
                    if (g_stomp_flash[i] > 0u) { r = 0u; g = 255u; b = 80u; }
                    else                       { r = 4u; g = 18u;  b = 6u; }
                    break;
                case PEDAL_FS_SCENE:
                    if (arg < st->scene_count) {
                        if (st->active_scene == arg) { r = 0u; g = 230u; b = 255u; }
                        else                         { r = 0u; g = 16u;  b = 20u; }
                    }
                    break;
                case PEDAL_FS_NEXT_SCENE:
                case PEDAL_FS_PREV_SCENE:
                    if (g_stomp_flash[i] > 0u) { r = 0u; g = 230u; b = 255u; }
                    else if (st->scene_count > 1u) { r = 0u; g = 16u; b = 20u; }
                    break;
                default:
                    break;
                }
                ik125_set_led_blink_cold(i, r, g, b, 0u, 0u);
            }
        } else {
            uint8_t blink = (uint8_t)(((tick_count / 18u) & 1u) != 0u);
            for (uint8_t i = 0u; i < 3u; i++) {
                uint8_t slot = (uint8_t)(active_bank * 3u + i);
                int valid = (slot < DSP_NUM_SLOTS) && dsp_slot_is_valid((int)slot);
                if (!valid) {
                    ik125_set_led_blink_cold(i, 0u, 0u, 0u, 0u, 0u);
                } else if (g_bank_preview) {
                    uint8_t cidx = dsp_slot_color(slot);
                    uint8_t r = k_palette_rgb[cidx][0];
                    uint8_t g = k_palette_rgb[cidx][1];
                    uint8_t b = k_palette_rgb[cidx][2];
                    if (blink) ik125_set_led_blink_cold(i, r, g, b, 0u, 0u);
                    else       ik125_set_led_blink_cold(i, r >> 3, g >> 3, b >> 3, 0u, 0u);
                } else if (slot == st->active_slot) {
                    uint8_t cidx = st->color_idx & 7u;
                    uint8_t r = k_palette_rgb[cidx][0];
                    uint8_t g = k_palette_rgb[cidx][1];
                    uint8_t b = k_palette_rgb[cidx][2];
                    if (st->bypass) {
                        if (blink) ik125_set_led_blink_cold(i, r >> 2, g >> 2, b >> 2, 0u, 0u);
                        else       ik125_set_led_blink_cold(i, 0u, 0u, 0u, 0u, 0u);
                    } else {
                        ik125_set_led_blink_cold(i, r, g, b, 0u, 0u);
                    }
                } else {
                    ik125_set_led_blink_cold(i, 12u, 12u, 14u, 0u, 0u);
                }
            }
        }

        /* AMP word LED pair (LED 5 left, LED 6 right) */
        if (ts->active || st->bypass) {
            ik125_set_word_rgb(IK125_LED_AMP_L, IK125_LED_AMP_R, 0u, 0u, 0u);
        } else {
            int a1 = (st->fx[FX_NAM1].enabled != 0u);
            int a2 = (st->fx[FX_NAM2].enabled != 0u && st->nam2_ready != 0u);
            if (a1 && a2) {
                ik125_set_led_blink_cold(IK125_LED_AMP_L, 0u, 110u, 255u, 0u, 0u);
                ik125_set_led_blink_cold(IK125_LED_AMP_R, 255u, 110u, 0u, 0u, 0u);
            } else if (a1) {
                ik125_set_word_rgb(IK125_LED_AMP_L, IK125_LED_AMP_R, 0u, 110u, 255u);
            } else if (a2) {
                ik125_set_word_rgb(IK125_LED_AMP_L, IK125_LED_AMP_R, 255u, 110u, 0u);
            } else {
                ik125_set_word_rgb(IK125_LED_AMP_L, IK125_LED_AMP_R, 0u, 0u, 0u);
            }
        }

        /* CAB word LED pair (LED 15 left, LED 16 right) */
        if (ts->active || st->bypass) {
            ik125_set_word_rgb(IK125_LED_CAB_L, IK125_LED_CAB_R, 0u, 0u, 0u);
        } else {
            int c1 = (st->fx[FX_CAB1].enabled != 0u);
            int c2 = (st->fx[FX_CAB2].enabled != 0u && !st->cab1_ir_long);
            if (c1 && c2) {
                ik125_set_led_blink_cold(IK125_LED_CAB_L, 0u, 170u, 255u, 0u, 0u);
                ik125_set_led_blink_cold(IK125_LED_CAB_R, 170u, 50u, 255u, 0u, 0u);
            } else if (c1) {
                ik125_set_word_rgb(IK125_LED_CAB_L, IK125_LED_CAB_R, 0u, 170u, 255u);
            } else if (c2) {
                ik125_set_word_rgb(IK125_LED_CAB_L, IK125_LED_CAB_R, 170u, 50u, 255u);
            } else {
                ik125_set_word_rgb(IK125_LED_CAB_L, IK125_LED_CAB_R, 0u, 0u, 0u);
            }
        }

        /* ALT word LED pair (LED 10 left, LED 11 right) */
        if (ts->active) {
            ik125_set_word_rgb(IK125_LED_ALT_L, IK125_LED_ALT_R, 0u, 0u, 0u);
        } else if (st->stomp_mode == 3u) {
            ik125_set_word_rgb(IK125_LED_ALT_L, IK125_LED_ALT_R, 0u, 190u, 255u);
        } else if (st->alt_layer) {
            ik125_set_word_rgb(IK125_LED_ALT_L, IK125_LED_ALT_R, 255u, 30u, 180u);
        } else if (g_edit_ticks > 0u) {
            ik125_set_word_rgb(IK125_LED_ALT_L, IK125_LED_ALT_R, 255u, 140u, 0u);
        } else if (st->stomp_mode == 1u) {
            ik125_set_word_rgb(IK125_LED_ALT_L, IK125_LED_ALT_R, 0u, 220u, 90u);
        } else {
            ik125_set_word_rgb(IK125_LED_ALT_L, IK125_LED_ALT_R, 0u, 0u, 0u);
        }
    }

    /* 14-Segment Display (0x0102, dirty-cached) */
    if (ts->active) {
        char tbuf[IK125_TUNER_TEXT_LEN];
        ik125_tuner_text(tbuf, ts->locked, (int)ts->midi_note, (int)ts->cents);
        ik125_set_display_cold(tbuf, 0u, 3u);
    } else if (g_overlay_ticks > 0u) {
        size_t len = 0u;
        while (g_overlay_txt[len] != '\0' && len < IK125_DISP_CHARS) len++;
        ik125_set_display_cold(g_overlay_txt, (len > 8u) ? 3u : 0u, (len > 8u) ? 0u : 3u);
    } else if (g_boot_text_ticks > 0u) {
        ik125_set_display_cold(IK125_BOOT_TEXT, 0u, 3u);
    } else if (st->bypass) {
        ik125_set_display_cold(" BYPASS ", 0u, 3u);
    } else if (st->stomp_mode == 3u) {
        ik125_set_display_cold(" LOOPER ", 0u, 3u);
    } else {
        const char *nm = dsp_slot_name((int)st->active_slot);
        char title[48];
        int num = (int)st->active_slot + 1;
        size_t pos = 0u;
        if (num >= 100) {
            title[pos++] = (char)('0' + (num / 100));
            title[pos++] = (char)('0' + ((num / 10) % 10));
            title[pos++] = (char)('0' + (num % 10));
        } else {
            title[pos++] = (char)('0' + (num / 10));
            title[pos++] = (char)('0' + (num % 10));
        }
        title[pos++] = ' ';
        if (st->scene_count > 1u) {
            title[pos++] = 'S';
            title[pos++] = (char)('1' + (st->active_scene & 3u));
            title[pos++] = ' ';
        }
        size_t name_start = pos;
        while (*nm == ' ') nm++;
        if (*nm == '\0') {
            const char *fb = "PRESET";
            while (*fb && pos < 30u) title[pos++] = *fb++;
        } else {
            while (*nm && pos < 30u) title[pos++] = *nm++;
            while (pos > name_start && title[pos - 1u] == ' ') pos--;
        }
        if (st->scene_count > 1u) {
            const char *sn = dsp_active_scene_name();
            while (sn && *sn == ' ') sn++;
            if (sn && *sn != '\0' && pos + 4u < sizeof(title)) {
                title[pos++] = ' ';
                title[pos++] = '-';
                title[pos++] = ' ';
                size_t sc_start = pos;
                while (*sn && pos + 1u < sizeof(title)) title[pos++] = *sn++;
                while (pos > sc_start && title[pos - 1u] == ' ') pos--;
            }
        }
        title[pos] = '\0';
        ik125_set_display_cold(title, (pos > 8u) ? 3u : 0u, (pos > 8u) ? 0u : 3u);
    }
}

static void ik125_panel_ui_tick_cold(const board_controls_t *hw_ctrl, uint32_t tick_count, int skip_leds) {
    if (!g_ui_inited) return;
    dsp_state_t *st = dsp_state();

    if (g_stomp_freeze_held != 0u) {
        if (st->active_slot != g_last_slot || tuner_state()->active || st->bypass) {
            g_stomp_freeze_held = 0u;
            freeze_set_trigger(0);
        } else {
            if (st->stomp_mode != 1u) g_stomp_freeze_held &= (uint8_t)~0x07u;
            if (st->ext_ctrl_mode == EXT_JACK_EXP_PEDAL) g_stomp_freeze_held &= (uint8_t)~0x18u;
            if (g_stomp_freeze_held == 0u) freeze_set_trigger(0);
        }
    }
    if (st->stomp_mode == 1u && g_bank_preview) {
        g_bank_preview   = 0u;
        g_bank_preview_t = 0u;
    }
    for (unsigned i = 0u; i < PEDAL_FS_COUNT; i++) {
        if (g_stomp_flash[i] > 0u) g_stomp_flash[i]--;
    }

    if (st->active_slot != g_last_slot) {
        if (g_panel.ready && g_last_slot != 0xFFu) g_boot_text_ticks = 0u;
        g_last_slot      = st->active_slot;
        g_last_scene     = st->active_scene;
        g_bank           = (uint8_t)(st->active_slot / 3u);
        g_bank_preview   = 0u;
        g_bank_preview_t = 0u;
        g_edit_ticks     = 0u;
        g_overlay_ticks  = 0u;
        g_param_enc_accel.valid = 0u;
    } else if (st->active_scene != g_last_scene) {
        g_last_scene = st->active_scene;
        if (g_panel.ready) fmt_scene_overlay(st->active_scene);
    }

    if (g_overlay_ticks > 0u) g_overlay_ticks--;
    if (g_edit_ticks > 0u)    g_edit_ticks--;
    if (g_bank_preview_t > 0u) {
        g_bank_preview_t--;
        if (g_bank_preview_t == 0u) {
            g_bank_preview = 0u;
            g_bank = (uint8_t)(st->active_slot / 3u);
        }
    }

    /* Periodic looper telemetry to OpenRig editor while in Looper mode (5 Hz) */
    if (st->stomp_mode == 3u && (tick_count % 20u) == 0u && g_host.send_looper_state) {
        g_host.send_looper_state();
    }

    /* Full-size TONEX Pedal EXT CONTROL jack (#183 expression pedal + v1.4.41 external single/dual
     * footswitches): polled at 100 Hz in all modes regardless of pedal_lock or front-panel readiness. */
    ik125_poll_ext_ctrl(st);

    /* Fallback to direct hardware FS_B pole if ik125 front panel isn't online yet */
    if (!g_panel.ready) {
        uint8_t cur_fsb = hw_ctrl->stomp_pressed ? 1u : 0u;
        if (cur_fsb && !g_prev_hw_fsb) {
            g_host.select_next_valid_slot();
        }
        g_prev_hw_fsb = cur_fsb;
        return;
    }

    knob_pickup_sync_ctx(&g_pickup_ctx, g_pickup, IK125_NUM_KNOBS,
                         st->active_slot, st->alt_layer, st->stomp_mode, st->pb_focus, st->knob_pickup);
    if (memcmp(&g_last_knobs, &st->knobs, sizeof(g_last_knobs)) != 0) {
        g_last_knobs = st->knobs;
        knob_pickup_unlatch_all(g_pickup, IK125_NUM_KNOBS);
    }

    if (st->pedal_lock != g_lock_was) {
        g_lock_was = st->pedal_lock;
        /* Unlocked: the knobs act from where they are now, nothing jumps */
        for (unsigned i = 0u; i < IK125_NUM_KNOBS; i++) {
            g_prev_knobs[i]  = g_panel.knobs[i];
            g_knob_active[i] = 0u;
        }
        knob_pickup_unlatch_all(g_pickup, IK125_NUM_KNOBS);
        set_overlay(g_lock_was ? "LOCK ON " : "LOCK OFF", 150u);
    }

    /* 1) 5 Analog Knobs (seeded after RT1011 initial burst settles for 150 ms) */
    if (g_panel.knobs_valid == 0x1Fu) {
        if (!g_knobs_seeded) {
            for (unsigned i = 0u; i < IK125_NUM_KNOBS; i++) g_prev_knobs[i] = g_panel.knobs[i];
            if (++g_knob_settle_t >= 15u) {
                g_knobs_seeded = 1u;
                g_last_knobs = st->knobs;
                knob_pickup_unlatch_all(g_pickup, IK125_NUM_KNOBS);
            }
        } else {
            for (unsigned k = 0u; k < IK125_NUM_KNOBS; k++) {
                float old_pos = g_prev_knobs[k];
                int fresh = (g_knob_active[k] == 0u);
                if (!knob_moved_ik129(g_panel.knobs[k], &g_prev_knobs[k], &g_knob_active[k])) continue;
                if (st->pedal_lock) {
                    set_overlay("LOCKED  ", 100u);
                    continue;
                }
                float pos = g_panel.knobs[k];
                uint8_t v = (uint8_t)(pos * 127.0f + 0.5f);
                if (v > 127u) v = 127u;

                /* Determine target value & real label for pickup takeover */
                float target = -1.0f;
                char lbl4[5] = "    ";
                int is_trim = 0;
                uint8_t ui_knob = (k > 0u) ? (uint8_t)(k - 1u) : 0u;
                if (st->stomp_mode == 3u) {
                    if (k == IK125_KNOB_GAIN) {
                        target = st->gain;
                        memcpy(lbl4, "GAIN", 5u);
                    }
                } else if (k == IK125_KNOB_GAIN) {
                    if (!st->alt_layer) {
                        target = st->gain;
                        memcpy(lbl4, "GAIN", 5u);
                    } else {
                        target = (float)st->input_trim_cc / 127.0f;
                        memcpy(lbl4, "IN  ", 5u);
                        is_trim = 1;
                    }
                } else if (k == IK125_KNOB_VOLUME && st->alt_layer && st->stomp_mode != 4u &&
                           knob_map_get(&st->knobs, 1u, 3u).block == KNOB_BUILTIN) {
                    target = (float)st->fx[FX_DELAY].p[2] / 127.0f;
                    memcpy(lbl4, "DLY ", 5u);
                } else {
                    target = g_host.knob_current_pos ? g_host.knob_current_pos(st, ui_knob) : -1.0f;
                    is_trim = ik125_knob_label(st, ui_knob, lbl4);
                }

                int pk = knob_pickup_step(&g_pickup[k], st->knob_pickup, old_pos, pos, target);
                if (pk == KNOB_PICKUP_TURN_UP || pk == KNOB_PICKUP_TURN_DOWN) {
                    char buf[9];
                    int turn_up = (pk == KNOB_PICKUP_TURN_UP);
                    if (is_trim == 1) {
                        uint8_t tcc = (uint8_t)(knob_pickup_clamp01(target) * 127.0f + 0.5f);
                        if (tcc > 127u) tcc = 127u;
                        fmt_trim_pickup_db_text(buf, tcc, turn_up);
                    } else {
                        fmt_knob_pickup_0_10_text(buf, lbl4, target, turn_up);
                    }
                    set_overlay(buf, 150u);
                    continue;
                }

                if (st->stomp_mode == 3u) {
                    if (k == IK125_KNOB_GAIN) {
                        st->gain = pos;
                        autosave_note_edit(st->active_slot);
                        dsp_sync_legacy_knobs_to_fx();
                        g_host.send_param_report(PARAM_GAIN, v);
                        knob_pickup_commit(&g_pickup[k], st->gain);
                        fmt_knob_0_10("GAIN", pos, 150u);
                    } else if (k >= IK125_KNOB_BASS && k <= IK125_KNOB_TREBLE) {
                        looper_tone_knob((int)(k - IK125_KNOB_BASS), pos);
                        COLD_RODATA static const char k_l[3][5] = { "LBAS", "LMID", "LTRB" };
                        fmt_knob_0_10(k_l[k - IK125_KNOB_BASS], pos, 150u);
                    } else {
                        looper_sel_knob(pos);
                        fmt_knob_0_10("LLVL", pos, 150u);
                    }
                    continue;
                }

                if (k == IK125_KNOB_GAIN) {
                    if (!st->alt_layer) {
                        st->gain = pos;
                        autosave_note_edit(st->active_slot);
                        dsp_sync_legacy_knobs_to_fx();
                        g_host.send_param_report(PARAM_GAIN, v);
                        knob_pickup_commit(&g_pickup[k], st->gain);
                        fmt_knob_0_10("GAIN", pos, 150u);
                    } else {
                        dsp_set_input_trim_cc(v);
                        g_host.send_param_report(PARAM_INPUT_TRIM, v);
                        knob_pickup_commit(&g_pickup[k], (float)st->input_trim_cc / 127.0f);
                        fmt_trim_db(v, 150u);
                    }
                } else if (k == IK125_KNOB_VOLUME && st->alt_layer && st->stomp_mode != 4u &&
                           knob_map_get(&st->knobs, 1u, 3u).block == KNOB_BUILTIN) {
                    autosave_note_edit(st->active_slot);
                    dsp_set_fx_enable(FX_DELAY, (v > 2u) ? 1u : 0u);
                    dsp_set_fx_param(FX_DELAY, 2u, v);
                    g_host.send_fx_state_reply();
                    knob_pickup_commit(&g_pickup[k], (float)st->fx[FX_DELAY].p[2] / 127.0f);
                    fmt_knob_0_10("DLY ", pos, 150u);
                } else {
                    g_host.knob_turned(st, ui_knob, pos, fresh);
                    float after = g_host.knob_current_pos ? g_host.knob_current_pos(st, ui_knob) : pos;
                    knob_pickup_commit(&g_pickup[k], after);
                    fmt_knob_display(is_trim, lbl4, st, pos, v);
                }
            }
        }
    }

    /* 2) 3 Endless Encoders (MODEL, PRESET, PARAMETER) */
    {
        int d_preset = ik125_panel_take_enc_delta(IK125_ENC_PRESET);
        if (d_preset != 0) {
            if (tuner_state()->active) set_tuner_on(0);
            int steps = (d_preset > 0) ? d_preset : -d_preset;
            if (steps > 4) steps = 4;
            for (int s = 0; s < steps; s++) {
                if (d_preset > 0) g_host.select_next_valid_slot();
                else              g_host.select_prev_valid_slot();
            }
        }

        int d_model = ik125_panel_take_enc_delta(IK125_ENC_MODEL);
        if (d_model != 0) {
            if (tuner_state()->active) set_tuner_on(0);
            int cur_pos = 0;
            for (int i = 0; i < FX_NUM_BLOCKS; i++) {
                if (st->chain_order[i] == st->pb_focus) { cur_pos = i; break; }
            }
            int next_pos = (cur_pos + d_model) % FX_NUM_BLOCKS;
            if (next_pos < 0) next_pos += FX_NUM_BLOCKS;
            st->pb_focus = st->chain_order[next_pos];
            g_param_idx  = default_param_for_block(st, st->pb_focus);
            g_param_enc_accel.valid = 0u;
            g_edit_ticks = 400u;
            fmt_block_state(st, st->pb_focus, 400u);
        }

        int d_param = ik125_panel_take_enc_delta(IK125_ENC_PARAM);
        if (d_param != 0 && st->pedal_lock) {
            set_overlay("LOCKED  ", 100u);
        } else if (d_param != 0) {
            if (tuner_state()->active) set_tuner_on(0);
            uint8_t blk = (st->pb_focus < FX_NUM_BLOCKS) ? st->pb_focus : FX_DRIVE;
            uint8_t next_cc = ik125_param_step(st->fx[blk].p[g_param_idx & 3u], d_param,
                                               tick_count, &g_param_enc_accel);
            autosave_note_edit(st->active_slot);
            dsp_set_fx_param(blk, g_param_idx & 3u, next_cc);
            g_host.send_fx_state_reply();
            g_edit_ticks = 400u;
            fmt_block_param(st, blk, g_param_idx & 3u, 400u);
        }
    }

    /* 3) 3 Encoder Push Buttons + 3 Footswitches (0 = pressed, 1 = released) */
    uint8_t cur_btns[IK125_NUM_BTNS];
    for (unsigned i = 0u; i < IK125_NUM_BTNS; i++) cur_btns[i] = g_panel.btns[i];

    if (g_fs_chord_cd > 0u) g_fs_chord_cd--;

    /* Reset per-button edge latches BEFORE chord detection so a newly pressed second
     * footswitch does not clear g_btn_consumed on the same tick and double-step banks. */
    for (unsigned i = 0u; i < IK125_NUM_BTNS; i++) {
        int pressed = (cur_btns[i] == 0u);
        int prev    = (g_prev_btns[i] == 0u);
        if (pressed && !prev) {
            g_btn_hold[i]     = 0u;
            g_btn_consumed[i] = 0u;
            if (i == IK125_BTN_PARAM) g_param_cycled = 0u;
        }
    }

    int fs_a = (cur_btns[IK125_BTN_FS_A] == 0u);
    int fs_b = (cur_btns[IK125_BTN_FS_B] == 0u);
    int fs_c = (cur_btns[IK125_BTN_FS_C] == 0u);
    int chord_ab = fs_a && fs_b && !fs_c && !g_btn_consumed[IK125_BTN_FS_A] && !g_btn_consumed[IK125_BTN_FS_B];
    int chord_bc = fs_b && fs_c && !fs_a && !g_btn_consumed[IK125_BTN_FS_B] && !g_btn_consumed[IK125_BTN_FS_C];
    int chords_ok = fs_ik129_chords_enabled(st->fs_trigger_mode, st->stomp_mode);
    int chord_fired = 0;

    if (chords_ok && (chord_ab || chord_bc)) {
        if (fs_a) g_btn_consumed[IK125_BTN_FS_A] = 1u;
        if (fs_b) g_btn_consumed[IK125_BTN_FS_B] = 1u;
        if (fs_c) g_btn_consumed[IK125_BTN_FS_C] = 1u;
        if (!g_fs_chord_active && g_fs_chord_cd == 0u) {
            g_fs_chord_active = 1u;
            g_fs_chord_cd     = 20u; /* 200 ms bounce guard */
            chord_fired       = 1;
            if (tuner_state()->active) {
                set_tuner_on(0);
            } else if (chord_ab) {
                if (st->stomp_mode != 3u) step_bank(-1);
            } else if (st->stomp_mode == 3u) {
                looper_cmd(4u, 0u, 0u, tick_count);
                if (g_host.send_looper_state) g_host.send_looper_state();
                set_overlay("STOP ALL", 120u);
            } else {
                step_bank(+1);
            }
        }
    } else if (!chords_ok || (!fs_a && !fs_b && !fs_c)) {
        g_fs_chord_active = 0u;
    }

    {
        uint8_t cur_fs_mask = (uint8_t)((fs_a ? 1u : 0u) | (fs_b ? 2u : 0u) | (fs_c ? 4u : 0u));
        uint8_t prev_fs_mask = (uint8_t)(((g_prev_btns[IK125_BTN_FS_A] == 0u) ? 1u : 0u) |
                                         ((g_prev_btns[IK125_BTN_FS_B] == 0u) ? 2u : 0u) |
                                         ((g_prev_btns[IK125_BTN_FS_C] == 0u) ? 4u : 0u));
        uint8_t consumed_fs_mask = (uint8_t)((g_btn_consumed[IK125_BTN_FS_A] ? 1u : 0u) |
                                             (g_btn_consumed[IK125_BTN_FS_B] ? 2u : 0u) |
                                             (g_btn_consumed[IK125_BTN_FS_C] ? 4u : 0u));
        uint8_t press_consume = 0u;
        int press_fire = fs_ik129_press_step(&g_fs_press_pend, cur_fs_mask, prev_fs_mask,
                                             consumed_fs_mask, st->fs_trigger_mode, st->stomp_mode,
                                             tuner_state()->active, g_fs_chord_active,
                                             chord_fired, &press_consume);
        for (unsigned k = 0u; k < 3u; k++) {
            if (press_consume & (1u << k)) g_btn_consumed[IK125_BTN_FS_A + k] = 1u;
        }
        if (press_fire >= 0) {
            if (tuner_state()->active) {
                set_tuner_on(0);
                g_fs_chord_active = 1u; /* ignore skewed second switch until all FS release */
            } else {
                ik125_activate_fs(st, (uint8_t)press_fire);
            }
        }
    }

    int tuner_was_active = tuner_state()->active;
    int stomp_tuner_changed = 0;

    for (unsigned i = 0u; i < IK125_NUM_BTNS; i++) {
        int pressed = (cur_btns[i] == 0u);
        int prev    = (g_prev_btns[i] == 0u);

        if (pressed && !prev) {
            if (!g_btn_consumed[i] && i >= IK125_BTN_FS_A && i <= IK125_BTN_FS_C) {
                if (st->stomp_mode == 3u && !tuner_state()->active) {
                    uint8_t loop_idx = (uint8_t)(i - IK125_BTN_FS_A);
                    looper_cmd(9u, loop_idx, 0u, tick_count);
                    if (g_host.send_looper_state) g_host.send_looper_state();
                    char lb[9] = { 'L', 'O', 'O', 'P', ' ', (char)('1' + loop_idx), ' ', ' ', '\0' };
                    set_overlay(lb, 120u);
                } else if (st->stomp_mode == 1u) {
                    g_btn_consumed[i] = 1u;
                    if (tuner_was_active) {
                        if (tuner_state()->active) set_tuner_on(0);
                    } else if (!stomp_tuner_changed) {
                        int prev_tuner = tuner_state()->active;
                        ik125_stomp_fs_press(st, (uint8_t)(i - IK125_BTN_FS_A));
                        if (tuner_state()->active != prev_tuner) stomp_tuner_changed = 1;
                    }
                }
            }
        } else if (pressed) {
            if (g_btn_hold[i] < 1000u) g_btn_hold[i]++;

            /* PARAMETER held 3 s: the knob lock flips (the P1..P4 step at 0.6 s is taken back) */
            if (i == IK125_BTN_PARAM && g_btn_hold[i] == LOCK_HOLD_TICKS && !tuner_state()->active) {
                g_btn_consumed[i] = 1u;
                if (g_param_cycled) g_param_idx = (uint8_t)((g_param_idx + 3u) & 3u);
                g_edit_ticks = 0u;
                st->pedal_lock = st->pedal_lock ? 0u : 1u;
                g_host.send_param_report(PARAM_PEDAL_LOCK, param_pedal_lock_value(st->pedal_lock));
                (void)g_host.persist_save_header_settings();
            }

            if (!g_btn_consumed[i]) {
                if (i == IK125_BTN_PRESET && g_btn_hold[i] == 80u) {
                    g_btn_consumed[i] = 1u;
                    set_tuner_on(!tuner_state()->active);
                } else if (i == IK125_BTN_MODEL && g_btn_hold[i] == 80u) {
                    g_btn_consumed[i] = 1u;
                    if (tuner_state()->active) set_tuner_on(0);
                    st->stomp_mode = pedal_fs_ik129_next_mode(st->stomp_mode);
                    g_host.send_param_report(PARAM_STOMP_MODE, param_stomp_mode_value(st->stomp_mode));
                    if (st->stomp_mode == 1u) {
                        g_bank_preview = 0u;
                        g_bank_preview_t = 0u;
                        set_overlay("MODE STMP", 150u);
                    } else if (st->stomp_mode == 3u) {
                        set_overlay("MODE LOOP", 150u);
                    } else {
                        set_overlay("MODE PRST", 150u);
                    }
                } else if (i == IK125_BTN_PARAM && g_btn_hold[i] == 60u) {
                    g_btn_consumed[i] = 1u;
                    g_param_cycled = 1u;
                    uint8_t blk = (st->pb_focus < FX_NUM_BLOCKS) ? st->pb_focus : FX_DRIVE;
                    g_param_idx = (uint8_t)((g_param_idx + 1u) & 3u);
                    g_param_enc_accel.valid = 0u;
                    g_edit_ticks = 400u;
                    fmt_block_param(st, blk, g_param_idx, 400u);
                } else if (i >= IK125_BTN_FS_A && i <= IK125_BTN_FS_C) {
                    if (st->stomp_mode == 3u) {
                        if (g_btn_hold[i] == 100u) {
                            g_btn_consumed[i] = 1u;
                            uint8_t loop_idx = (uint8_t)(i - IK125_BTN_FS_A);
                            looper_cmd(10u, loop_idx, 0u, tick_count);
                            if (g_host.send_looper_state) g_host.send_looper_state();
                            char cl[9] = { 'C', 'L', 'R', ' ', 'L', (char)('1' + loop_idx), ' ', ' ', '\0' };
                            set_overlay(cl, 120u);
                        }
                    } else if (fs_ik129_holds_enabled(st->fs_trigger_mode, st->stomp_mode) && g_btn_hold[i] == 120u) {
                        g_btn_consumed[i] = 1u;
                        if (i == IK125_BTN_FS_C) {
                            set_tuner_on(!tuner_state()->active);
                        } else if (i == IK125_BTN_FS_A) {
                            toggle_bypass(st);
                        } else {
                            if (st->stomp_hold_action == 1u) toggle_bypass(st);
                            else set_tuner_on(!tuner_state()->active);
                        }
                    }
                }
            }
        } else if (!pressed && prev) {
            if (i >= IK125_BTN_FS_A && i <= IK125_BTN_FS_C) {
                uint8_t fbit = (uint8_t)(1u << (i - IK125_BTN_FS_A));
                if (g_stomp_freeze_held & fbit) {
                    g_stomp_freeze_held &= (uint8_t)~fbit;
                    if (g_stomp_freeze_held == 0u) freeze_set_trigger(0);
                }
            }
            if (!g_btn_consumed[i]) {
                if (i == IK125_BTN_PRESET) {
                    if (tuner_state()->active) {
                        set_tuner_on(0);
                    } else if (g_edit_ticks > 0u || g_bank_preview) {
                        g_edit_ticks = 0u;
                        g_overlay_ticks = 0u;
                        g_bank_preview = 0u;
                        g_bank_preview_t = 0u;
                    } else {
                        toggle_bypass(st);
                    }
                } else if (i == IK125_BTN_MODEL) {
                    if (tuner_state()->active) {
                        set_tuner_on(0);
                    } else {
                        uint8_t blk = (st->pb_focus < FX_NUM_BLOCKS) ? st->pb_focus : FX_DRIVE;
                        autosave_note_edit(st->active_slot);
                        dsp_set_fx_enable(blk, st->fx[blk].enabled ? 0u : 1u);
                        g_host.send_fx_state_reply();
                        g_edit_ticks = 400u;
                        fmt_block_state(st, blk, 400u);
                    }
                } else if (i == IK125_BTN_PARAM) {
                    if (tuner_state()->active) {
                        set_tuner_on(0);
                    } else {
                        st->alt_layer ^= 1u;
                        set_overlay(st->alt_layer ? "ALT  ON " : "ALT OFF ", 150u);
                    }
                } else if (i >= IK125_BTN_FS_A && i <= IK125_BTN_FS_C) {
                    if (tuner_state()->active) {
                        set_tuner_on(0);
                    } else if (st->stomp_mode != 3u && st->stomp_mode != 1u && st->fs_trigger_mode == FS_TRIG_RELEASE) {
                        ik125_activate_fs(st, (uint8_t)(i - IK125_BTN_FS_A));
                    }
                }
            }
            g_btn_hold[i]     = 0u;
            g_btn_consumed[i] = 0u;
        }
        g_prev_btns[i] = cur_btns[i];
    }

    g_boot_text_ticks = ik125_boot_text_step(g_boot_text_ticks, cur_btns,
                                             tuner_state()->active || g_overlay_ticks > 0u);
    update_leds_and_display(st, tick_count, skip_leds);
}

/* ── Thin OCRAM entry trampolines (safe even if SDRAM cold code isn't ready) ── */

void ik125_panel_init(void) {
    if (!cold_code_ready()) return;
    ik125_panel_init_cold();
}

void ik125_panel_poll(void) {
    if (!g_hw_inited || !cold_code_ready()) return;
    ik125_panel_poll_cold();
}

void ik125_panel_ui_init(const pedal_ui_host_t *host) {
    if (!cold_code_ready()) return;
    ik125_panel_ui_init_cold(host);
}

void ik125_panel_ui_tick(const board_controls_t *hw_ctrl, uint32_t tick_count, int skip_leds) {
    if (!cold_code_ready()) return;
    ik125_panel_ui_tick_cold(hw_ctrl, tick_count, skip_leds);
}

void ik125_panel_set_led(uint8_t led_id, uint8_t r, uint8_t g, uint8_t b) {
    if (!cold_code_ready()) return;
    ik125_set_led_blink_cold(led_id, r, g, b, 0u, 0u);
}

void ik125_panel_set_display(const char *text, uint8_t scroll_mode, uint8_t align) {
    if (!cold_code_ready()) return;
    ik125_set_display_cold(text, scroll_mode, align);
}

int ik125_panel_take_enc_delta(uint8_t enc_id) {
    if (enc_id >= IK125_NUM_ENCS) return 0;
    int d = (int)g_panel.enc_delta[enc_id];
    g_panel.enc_delta[enc_id] = 0;
    return d;
}

void ik125_panel_set_diag_override(uint8_t active) {
    g_diag_override = active ? 1u : 0u;
    if (!g_diag_override && cold_code_ready()) ik125_invalidate_caches();
}
