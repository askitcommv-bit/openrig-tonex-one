/* Non-blocking RT1061 EXT CONTROL expression pedal driver for full-size TONEX Pedal (ik129).
 * Compiled ONLY into ik129_sources() in build_and_boot.py.
 *
 * Confirmed pins (#183, both boards):
 *   Physical Ring : GPIO_AD_B1_00 (GPIO1_IO16, ADC1 IN5)
 *   Physical Tip  : GPIO_AD_B1_01 (GPIO1_IO17, ADC1 IN6)
 *   Plug detect   : GPIO_B1_11    (GPIO2_IO27), high = plugged in, hardware bias preserved
 *
 * Supports both TRS expression pedal polarities automatically by probing each pin with the
 * RT1061 22 kOhm pull-up (0xF000) while the other pin is Hi-Z (0x0000), waiting 10 ms to settle
 * on every pull-up switch, and locking the winning polarity once connected.
 */
#include "exp_pedal_hw.h"
#include "exp_pedal.h"
#include "codec.h"
#include "cold.h"
#include "../deps/imxrt.h"

#define EXP_ADC_CH_RING 5u  /* GPIO_AD_B1_00 */
#define EXP_ADC_CH_TIP  6u  /* GPIO_AD_B1_01 */

static exp_pedal_t g_exp;
static ext_sw_t    g_ext_sw;
static uint8_t     g_inited;
static uint8_t     g_prev_plug;
static uint8_t     g_prev_mode;
static uint8_t     g_pol;
static uint8_t     g_probe_phase; /* 1..6 non-blocking dual-polarity probe (60 ms/cycle) */
static uint8_t     g_conn_phase;  /* 0=kick sup, 1=wait sup, 2..4=wait wip */
static uint8_t     g_sw_phase;    /* 0=kick tip, 1=wait tip, 2=wait ring */
static uint16_t    g_sw_tip_raw;
static uint16_t    g_ring_sup_a;
static uint16_t    g_tip_wip_a;
static uint16_t    g_tip_sup_b;
static uint16_t    g_ring_wip_b;
static uint16_t    g_sup_raw;

COLD_TEXT static void exp_apply_polarity(uint8_t pol) {
    if (pol == EXP_POL_TIP_SUP) {
        IOMUXC_SW_PAD_CTL_PAD_GPIO_AD_B1_00 = 0x0000u; /* Ring = Hi-Z wiper */
        IOMUXC_SW_PAD_CTL_PAD_GPIO_AD_B1_01 = 0xF000u; /* Tip  = 22 kOhm pull-up supply */
    } else if (pol == 2u) {
        IOMUXC_SW_PAD_CTL_PAD_GPIO_AD_B1_00 = 0xF000u; /* Ring = 22 kOhm pull-up (switch) */
        IOMUXC_SW_PAD_CTL_PAD_GPIO_AD_B1_01 = 0xF000u; /* Tip  = 22 kOhm pull-up (switch) */
    } else {
        IOMUXC_SW_PAD_CTL_PAD_GPIO_AD_B1_00 = 0xF000u; /* Ring = 22 kOhm pull-up supply */
        IOMUXC_SW_PAD_CTL_PAD_GPIO_AD_B1_01 = 0x0000u; /* Tip  = Hi-Z wiper */
    }
}

COLD_TEXT static uint8_t exp_sup_ch(uint8_t pol) {
    return (pol == EXP_POL_TIP_SUP) ? EXP_ADC_CH_TIP : EXP_ADC_CH_RING;
}

COLD_TEXT static uint8_t exp_wip_ch(uint8_t pol) {
    return (pol == EXP_POL_TIP_SUP) ? EXP_ADC_CH_RING : EXP_ADC_CH_TIP;
}

COLD_TEXT static void exp_start_probe(void) {
    exp_apply_polarity(EXP_POL_RING_SUP);
    g_probe_phase = 1u;
}

void exp_pedal_hw_init(void) {
    if (g_inited || !codec_board_confirmed()) return;

    /* Plug detect on GPIO_B1_11 (GPIO2_IO27): input, leave external bias intact. */
    IOMUXC_SW_MUX_CTL_PAD_GPIO_B1_11 = 0x15u;
    GPIO2_GDIR &= ~(1u << 27);

    /* Both jack contacts as analog inputs; pull-up applied dynamically per probe phase. */
    IOMUXC_SW_MUX_CTL_PAD_GPIO_AD_B1_00 = 0x05u;
    GPIO1_GDIR &= ~(1u << 16);
    IOMUXC_SW_MUX_CTL_PAD_GPIO_AD_B1_01 = 0x05u;
    GPIO1_GDIR &= ~(1u << 17);
    exp_apply_polarity(EXP_POL_RING_SUP);

    /* Configure & calibrate ADC1 identically to board.c (12-bit, ADACK, long sample, 8-sample avg). */
    IMXRT_ADC1.CFG = (2u << 2) | (3u << 0) | (1u << 4) | (3u << 8) | (1u << 14);
    IMXRT_ADC1.GC  = (1u << 0) | (1u << 5);
    IMXRT_ADC1.GC |= (1u << 7);
    for (int t = 0; t < 100000 && (IMXRT_ADC1.GC & (1u << 7)); t++) {}

    exp_pedal_init(&g_exp);
    ext_sw_init(&g_ext_sw);
    g_prev_plug   = 0u;
    g_prev_mode   = EXT_JACK_EXP_PEDAL;
    g_pol         = EXP_POL_RING_SUP;
    g_probe_phase = 0u;
    g_conn_phase  = 0u;
    g_sw_phase    = 0u;
    g_sw_tip_raw  = 4095u;
    g_ring_sup_a  = 0u;
    g_tip_wip_a   = 0u;
    g_tip_sup_b   = 0u;
    g_ring_wip_b  = 0u;
    g_sup_raw     = 0u;
    g_inited      = 1u;
}

COLD_TEXT int exp_pedal_hw_poll_ex(uint8_t mode, float *pos_out, uint8_t *sw_press, uint8_t *sw_rel) {
    if (sw_press) *sw_press = 0u;
    if (sw_rel)   *sw_rel   = 0u;
    if (!g_inited) {
        if (!codec_board_confirmed()) return 0;
        exp_pedal_hw_init();
        return 0;
    }

    mode = fs_ext_jack_mode_sanitize(mode);
    int plug = ((GPIO2_PSR & (1u << 27)) != 0u) ? 1 : 0;

    if (mode != g_prev_mode) {
        g_prev_mode = mode;
        g_probe_phase = 0u;
        g_conn_phase  = 0u;
        g_sw_phase    = 0u;
        exp_pedal_reset_conn(&g_exp);
        if (mode == EXT_JACK_EXP_PEDAL) {
            ext_sw_step(&g_ext_sw, EXT_JACK_EXP_PEDAL, 0, 4095u, 4095u, 1u, sw_press, sw_rel);
            exp_apply_polarity(EXP_POL_RING_SUP);
            g_prev_plug = 0u;
            return 0;
        } else {
            exp_apply_polarity(2u); /* Both Tip & Ring pulled up 22 kOhm */
            ext_sw_step(&g_ext_sw, mode, 0, 4095u, 4095u, 1u, sw_press, sw_rel);
            return 0;
        }
    }

    if (mode != EXT_JACK_EXP_PEDAL) {
        if (!plug) {
            g_sw_phase = 0u;
            ext_sw_step(&g_ext_sw, mode, 0, 4095u, 4095u, 1u, sw_press, sw_rel);
            return 0;
        }
        int dual = (mode >= EXT_JACK_SW2_NO);
        if (g_sw_phase == 0u) {
            exp_apply_polarity(2u);
            IMXRT_ADC1.HC0 = EXP_ADC_CH_TIP;
            g_sw_phase = 1u;
            return 0;
        }
        if ((IMXRT_ADC1.HS & 1u) == 0u) return 0;
        uint16_t raw = (uint16_t)(IMXRT_ADC1.R0 & 0xFFFu);
        if (!dual) {
            IMXRT_ADC1.HC0 = EXP_ADC_CH_TIP;
            ext_sw_step(&g_ext_sw, mode, 1, raw, 4095u, 1u, sw_press, sw_rel);
            return 0;
        }
        if (g_sw_phase == 1u) {
            g_sw_tip_raw = raw;
            IMXRT_ADC1.HC0 = EXP_ADC_CH_RING;
            g_sw_phase = 2u;
            return 0;
        }
        IMXRT_ADC1.HC0 = EXP_ADC_CH_TIP;
        g_sw_phase = 1u;
        ext_sw_step(&g_ext_sw, mode, 1, g_sw_tip_raw, raw, 2u, sw_press, sw_rel);
        return 0;
    }

    if (!plug) {
        g_prev_plug   = 0u;
        g_probe_phase = 0u;
        g_conn_phase  = 0u;
        (void)exp_pedal_step_pol(&g_exp, 0, g_pol, 0u, 0u, 1u, pos_out);
        return 0;
    }

    if (!g_prev_plug) {
        /* Rising plug-detect edge: apply Ring-supply polarity and wait 10 ms before reading. */
        g_prev_plug  = 1u;
        g_conn_phase = 0u;
        exp_start_probe();
        return 0;
    }

    if (!g_exp.connected) {
        switch (g_probe_phase) {
        case 0u:
            exp_start_probe();
            return 0;
        case 1u:
            IMXRT_ADC1.HC0 = EXP_ADC_CH_RING;
            g_probe_phase  = 2u;
            return 0;
        case 2u:
            if ((IMXRT_ADC1.HS & 1u) == 0u) return 0;
            g_ring_sup_a   = (uint16_t)(IMXRT_ADC1.R0 & 0xFFFu);
            IMXRT_ADC1.HC0 = EXP_ADC_CH_TIP;
            g_probe_phase  = 3u;
            return 0;
        case 3u:
            if ((IMXRT_ADC1.HS & 1u) == 0u) return 0;
            g_tip_wip_a = (uint16_t)(IMXRT_ADC1.R0 & 0xFFFu);
            exp_apply_polarity(EXP_POL_TIP_SUP);
            g_probe_phase = 4u;
            return 0;
        case 4u:
            IMXRT_ADC1.HC0 = EXP_ADC_CH_TIP;
            g_probe_phase  = 5u;
            return 0;
        case 5u:
            if ((IMXRT_ADC1.HS & 1u) == 0u) return 0;
            g_tip_sup_b    = (uint16_t)(IMXRT_ADC1.R0 & 0xFFFu);
            IMXRT_ADC1.HC0 = EXP_ADC_CH_RING;
            g_probe_phase  = 6u;
            return 0;
        case 6u: {
            if ((IMXRT_ADC1.HS & 1u) == 0u) return 0;
            g_ring_wip_b = (uint16_t)(IMXRT_ADC1.R0 & 0xFFFu);

            uint8_t  pol = EXP_POL_RING_SUP;
            uint16_t wip = 0u, sup = 0u;
            if (exp_pedal_probe_pick(
                    g_ring_sup_a, g_tip_wip_a, g_tip_sup_b, g_ring_wip_b,
                    &pol, &wip, &sup)) {
                (void)exp_pedal_step_pol(&g_exp, 1, pol, wip, sup, 6u, pos_out);
                if (g_exp.connected) {
                    g_pol        = pol;
                    g_conn_phase = 0u;
                    exp_apply_polarity(g_pol);
                    return 0;
                }
            } else {
                (void)exp_pedal_step_pol(&g_exp, 1, g_exp.pol, 0xFFFFu, 0u, 6u, pos_out);
            }
            exp_start_probe();
            return 0;
        }
        default:
            exp_start_probe();
            return 0;
        }
    }

    /* Connected: lock pull-up polarity and poll 1x supply + 3x wiper per cycle. */
    if (g_conn_phase == 0u) {
        IMXRT_ADC1.HC0 = exp_sup_ch(g_pol);
        g_conn_phase   = 1u;
        return 0;
    }

    if ((IMXRT_ADC1.HS & 1u) == 0u) return 0;
    uint16_t raw = (uint16_t)(IMXRT_ADC1.R0 & 0xFFFu);

    if (g_conn_phase == 1u) {
        g_sup_raw      = raw;
        IMXRT_ADC1.HC0 = exp_wip_ch(g_pol);
        g_conn_phase   = 2u;
        return 0;
    }

    uint8_t dt_ticks = (g_conn_phase == 2u) ? 2u : 1u;
    if (g_conn_phase >= 4u) {
        g_conn_phase   = 1u;
        IMXRT_ADC1.HC0 = exp_sup_ch(g_pol);
    } else {
        g_conn_phase++;
        IMXRT_ADC1.HC0 = exp_wip_ch(g_pol);
    }

    int moved = exp_pedal_step_pol(&g_exp, 1, g_pol, raw, g_sup_raw, dt_ticks, pos_out);
    if (!g_exp.connected) {
        g_conn_phase = 0u;
        exp_start_probe();
        return 0;
    }
    return moved;
}
