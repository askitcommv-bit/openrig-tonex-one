#include "codec.h"
#include "codec_ring_guard.h"
#include "cold.h"
#include "board.h"
#include "ik129_dualgain.h"
#include "../deps/imxrt.h"
#include <stddef.h>

extern void *memset(void *dst, int c, size_t n);

#define NVIC_ISER1_REG (*(volatile uint32_t *)0xE000E104u)
#define NVIC_ICER1_REG (*(volatile uint32_t *)0xE000E184u)
#define NVIC_ICPR1_REG (*(volatile uint32_t *)0xE000E284u)

#ifndef CODEC_USE_EDMA
#define CODEC_USE_EDMA 1
#endif

#define HW_RING_FRAMES       256u
#define HW_RING_MASK         (HW_RING_FRAMES - 1u)
#if DSP_BLOCK_SIZE == 24
#define HW_TX_TARGET_FRAMES  72u
#else
#define HW_TX_TARGET_FRAMES  88u
#endif
#ifndef HW_TX_FIFO_MAX_WORDS
#define HW_TX_FIFO_MAX_WORDS 2u
#endif

#define IK129_PCM186X_ADDR 0x4Au
#define IK129_PCM1789_ADDR 0x4Cu
#define IK129_MCP4451_ADDR 0x2Cu

#if CODEC_USE_EDMA
/* Non-cacheable OCRAM (.usbdma, MPU Region 2) hardware-circular stereo rings: 256 x 2 x 4 = 2048 B each. */
static int32_t g_dma_rx[HW_RING_FRAMES * 2u] __attribute__((section(".usbdma.saiaudio"), aligned(2048)));
static int32_t g_dma_tx[HW_RING_FRAMES * 2u] __attribute__((section(".usbdma.saiaudio"), aligned(2048)));
#else
static int32_t  g_hw_rx_l[HW_RING_FRAMES] __attribute__((section(".dtcm")));
static int32_t  g_hw_rx_r[HW_RING_FRAMES] __attribute__((section(".dtcm")));
#endif
static volatile uint32_t g_hw_rx_wr __attribute__((section(".dtcm")));
static volatile uint32_t g_hw_rx_rd __attribute__((section(".dtcm")));

#if !CODEC_USE_EDMA
static int32_t  g_hw_tx_l[HW_RING_FRAMES] __attribute__((section(".dtcm")));
static int32_t  g_hw_tx_r[HW_RING_FRAMES] __attribute__((section(".dtcm")));
#endif
static volatile uint32_t g_hw_tx_wr __attribute__((section(".dtcm")));
static volatile uint32_t g_hw_tx_rd __attribute__((section(".dtcm")));

static codec_stats_t g_cstats __attribute__((section(".dtcm")));
static volatile uint8_t g_test_tone_mode __attribute__((section(".dtcm")));
#if CODEC_USE_EDMA
static volatile uint8_t g_edma_paused __attribute__((section(".dtcm")));
#endif
#if !CODEC_USE_EDMA
static uint32_t g_isr_phase __attribute__((section(".dtcm")));
#endif
static uint32_t g_wr_phase  __attribute__((section(".dtcm")));
static volatile int32_t g_tx_vol_q15 __attribute__((section(".dtcm"))) = 0x8000;

static float g_dc_xl1 = 0.0f, g_dc_yl1 = 0.0f;
static float g_dc_xr1 = 0.0f, g_dc_yr1 = 0.0f;
static ik129_dualgain_t g_dualgain;

/* 0..+12.0 dB in 0.5 dB steps for OpenRig HP boost on ik129. */
static const float k_ik129_boost_lin[25] = {
    1.000000f, 1.059254f, 1.122018f, 1.188502f, 1.258925f,
    1.333521f, 1.412538f, 1.496236f, 1.584893f, 1.678804f,
    1.778279f, 1.883649f, 1.995262f, 2.113489f, 2.238721f,
    2.371374f, 2.511886f, 2.660725f, 2.818383f, 2.985383f,
    3.162278f, 3.349654f, 3.548134f, 3.758374f, 3.981072f
};
static float g_ik129_boost_gain = 1.0f;
static uint8_t g_ik129_adc_pad  = 0xFFu; /* unknown until startup PGA writes succeed */
/* Set once the PCM1863 answered on LPI2C2: this build runs on a TONEX Pedal (codec_board_confirmed). */
static uint8_t g_board_confirmed = 0u;
/* codec_board_variant: 1 = no MCP4451 at 0x2C (it NACKs), 2 = it answered; 0 until the board check. */
static uint8_t g_board_variant = 0u;
static uint8_t g_pcm_reg_cache[21];
static uint8_t g_pcm_reg_cached = 0u;
static uint8_t g_pcm_page = 0u;

static inline int32_t tx_scale(int32_t s) {
    return (int32_t)(((int64_t)s * (int64_t)g_tx_vol_q15) >> 15);
}

static void ik129_lpi2c_cfg(IMXRT_LPI2C_t *L) {
    L->MCR = (1u << 1);
    L->MCR = 0u;
    L->MCFGR1 = 3u;
    L->MCCR0 = (5u << 24) | (10u << 16) | (10u << 8) | 20u;
    L->MFCR = 0u;
    L->MCR = 1u;
}

static int ik129_lpi2c_put(IMXRT_LPI2C_t *L, uint32_t w) {
    for (uint32_t to = 0; to < 200000u; to++) {
        if ((L->MFSR & 0x7u) < 3u) { L->MTDR = w; return 1; }
        if (L->MSR & ((1u << 10) | (1u << 11))) return 0;
    }
    return 0;
}

static int ik129_lpi2c_write_reg(IMXRT_LPI2C_t *L, uint8_t addr7, uint8_t reg, uint8_t val) {
    L->MCR |= (1u << 9) | (1u << 8);
    L->MSR = 0x7F00u;
    if (!ik129_lpi2c_put(L, (4u << 8) | ((uint32_t)addr7 << 1)) ||
        !ik129_lpi2c_put(L, reg) ||
        !ik129_lpi2c_put(L, val) ||
        !ik129_lpi2c_put(L, (2u << 8))) {
        L->MSR = 0x7F00u;
        return 0;
    }
    for (uint32_t to = 0; !(L->MSR & ((1u << 9) | (1u << 10) | (1u << 11))) && to < 400000u; to++) {}
    uint32_t st = L->MSR;
    L->MSR = 0x7F00u;
    return ((st & (1u << 9)) && !(st & ((1u << 10) | (1u << 11) | (1u << 12)))) ? 1 : 0;
}

static int ik129_lpi2c_read_reg(IMXRT_LPI2C_t *L, uint8_t addr7, uint8_t reg, uint8_t *val_out) {
    L->MCR |= (1u << 9) | (1u << 8);
    L->MSR = 0x7F00u;
    if (!ik129_lpi2c_put(L, (4u << 8) | ((uint32_t)addr7 << 1)) ||
        !ik129_lpi2c_put(L, reg) ||
        !ik129_lpi2c_put(L, (4u << 8) | (((uint32_t)addr7 << 1) | 1u)) ||
        !ik129_lpi2c_put(L, (1u << 8) | 0u) ||
        !ik129_lpi2c_put(L, (2u << 8))) {
        L->MSR = 0x7F00u;
        return 0;
    }
    int got = 0;
    uint8_t v = 0;
    for (uint32_t to = 0; to < 400000u; to++) {
        uint32_t st = L->MSR;
        if (st & ((1u << 10) | (1u << 11))) { got = -1; break; }
        if (st & (1u << 1)) { v = (uint8_t)(L->MRDR & 0xFFu); got = 1; }
        if (st & (1u << 9)) break;
    }
    L->MSR = 0x7F00u;
    if (got == 1) {
        if (val_out) *val_out = v;
        return 1;
    }
    return 0;
}

/* Address-only probe (START, address + write, STOP): 1 = something acknowledged. */
/* Waits until the master is idle (MSR.MBF clear), so nothing of the last transfer is left. */
COLD_TEXT static void ik129_lpi2c_idle(IMXRT_LPI2C_t *L) {
    for (uint32_t to = 0; (L->MSR & (1u << 24)) && to < 400000u; to++) {}
}

/* A NACK sets NDF before the STOP has gone out. Judging there (as the register helpers do, where
 * a device answers) let that STOP land in the next probe: every result came one address late
 * (pedal.8 report: every other address "answered"). So collect every flag until this probe's own
 * STOP is done, clearing NDF so a master that waits on it sends the queued STOP. */
COLD_TEXT static int ik129_lpi2c_probe(IMXRT_LPI2C_t *L, uint8_t addr7) {
    ik129_lpi2c_idle(L);
    L->MCR |= (1u << 9) | (1u << 8);
    L->MSR = 0x7F00u;
    uint32_t acc = 0;
    if (!ik129_lpi2c_put(L, (4u << 8) | ((uint32_t)addr7 << 1)) || !ik129_lpi2c_put(L, (2u << 8))) {
        acc = 1u << 10;
    }
    for (uint32_t to = 0; !(acc & (1u << 9)) && to < 400000u; to++) {
        uint32_t st = L->MSR;
        acc |= st;
        if (st & (1u << 10)) L->MSR = 1u << 10;
        if (st & (1u << 11)) break;
    }
    ik129_lpi2c_idle(L);
    L->MCR |= (1u << 9) | (1u << 8);
    L->MSR = 0x7F00u;
    return ((acc & (1u << 9)) && !(acc & ((1u << 10) | (1u << 11) | (1u << 12)))) ? 1 : 0;
}

/* Both buses in one map: LPI2C2 (PCM1863 0x4A, EEPROM 0x53) and LPI2C3 (the MCP4451 at 0x2C on
 * the boards that have it, the board-variant marker). Their addresses don't overlap. */
COLD_TEXT void codec_i2c_scan(uint32_t map[4]) {
    for (uint8_t a = 0x08u; a <= 0x77u; a++) {
        if (ik129_lpi2c_probe(&IMXRT_LPI2C2, a) || ik129_lpi2c_probe(&IMXRT_LPI2C3, a)) {
            map[a >> 5] |= 1u << (a & 31u);
        }
    }
}

static int ik129_mcp4451_write(uint8_t ch, uint8_t val) {
    static const uint8_t reg_map[4] = { 0u, 1u, 6u, 7u };
    if (ch >= 4u) return 0;
    return ik129_lpi2c_write_reg(&IMXRT_LPI2C3, IK129_MCP4451_ADDR, (uint8_t)(reg_map[ch] << 4), val);
}

static inline int32_t next_tri_440(uint32_t *phase_ptr) {
    uint32_t ph = *phase_ptr + 39370534u;
    *phase_ptr = ph;
    int32_t tri = (int32_t)(ph >> 1);
    if (ph & 0x80000000u) tri = 0x7FFFFFFF - tri;
    tri -= 0x20000000;
    return (tri >> 1) * 3;
}

/* SAI1 transport for ik129 (48 kHz 2x32-bit Stereo I2S):
 * RX Slot 0 is the low-gain guitar input; Slot 1 is the same signal hotter (+20.8 dB measured on one unit).
 * TX drives all 4 lanes in lockstep (B0_12 = Main Out / Headphone DAC) via linked eDMA Ch 1..4 (0 ISR). */
#if CODEC_USE_EDMA
_Static_assert((HW_RING_FRAMES & (HW_RING_FRAMES - 1u)) == 0u, "HW_RING_FRAMES must be power of 2");
_Static_assert(HW_RING_FRAMES <= 256u, "eDMA CITER is 9-bit and ring mask assumes <= 256");
_Static_assert(HW_TX_TARGET_FRAMES + (uint32_t)DSP_BLOCK_SIZE < HW_RING_FRAMES, "TX target + block exceeds eDMA ring");
static inline __attribute__((always_inline)) void codec_sync_dma(void) {
    uint32_t rx_pos = (((uintptr_t)DMA_TCD0_DADDR - (uintptr_t)g_dma_rx) >> 3) & HW_RING_MASK;
    uint32_t tx_pos = (((uintptr_t)DMA_TCD1_SADDR - (uintptr_t)g_dma_tx) >> 3) & HW_RING_MASK;
    __asm__ volatile("dmb" ::: "memory");
    uint32_t rx_adv = (rx_pos - g_hw_rx_wr) & HW_RING_MASK;
    g_hw_rx_wr += rx_adv;
    g_cstats.rx_frames += rx_adv;
    uint32_t tx_adv = (tx_pos - g_hw_tx_rd) & HW_RING_MASK;
    g_hw_tx_rd += tx_adv;
    g_cstats.tx_frames += tx_adv;
    uint32_t rcsr = I2S1_RCSR;
    if (rcsr & (I2S_RCSR_FEF | I2S_RCSR_SEF)) {
        I2S1_RCSR = (rcsr & 0xFFE3FFFFu) | I2S_RCSR_FEF | I2S_RCSR_SEF;
        g_cstats.rx_overruns++;
    }
    uint32_t tcsr = I2S1_TCSR;
    if (tcsr & (I2S_TCSR_FEF | I2S_TCSR_SEF)) {
        I2S1_TCSR = (tcsr & 0xFFE3FFFFu) | I2S_TCSR_FEF | I2S_TCSR_SEF;
        g_cstats.tx_underruns++;
    }
    g_cstats.last_rcsr = rcsr;
    g_cstats.last_tcsr = tcsr;
    if (DMA_ES & 0x80000000u) g_cstats.isr_count = DMA_ES;
}
#else
static void sai1_isr(void) {
    g_cstats.isr_count++;
    uint32_t rcsr = I2S1_RCSR;
    g_cstats.last_rcsr = rcsr;
    if (rcsr & (I2S_RCSR_FEF | I2S_RCSR_SEF)) {
        I2S1_RCSR = (rcsr & 0xFFE3FFFFu) | I2S_RCSR_FEF | I2S_RCSR_SEF;
    }
    uint32_t tcsr = I2S1_TCSR;
    g_cstats.last_tcsr = tcsr;
    if (tcsr & (I2S_TCSR_FEF | I2S_TCSR_SEF)) {
        I2S1_TCSR = (tcsr & 0xFFE3FFFFu) | I2S_TCSR_FEF | I2S_TCSR_SEF;
    }

    for (int iter = 0; iter < 16; iter++) {
        uint32_t rfr = I2S1_RFR0;
        uint32_t words = ((rfr >> 16) - rfr) & 0x3Fu;
        if (words < 2u) break;
        int32_t l = (int32_t)I2S1_RDR0;
        int32_t r = (int32_t)I2S1_RDR0;
        int32_t al = (l < 0) ? -l : l;
        int32_t ar = (r < 0) ? ~r : r; /* ~r: this channel does clip, and -INT32_MIN overflows */
        if (al > g_cstats.last_adc_l_pk) g_cstats.last_adc_l_pk = al;
        if (ar > g_cstats.last_adc_r_pk) g_cstats.last_adc_r_pk = ar;
        uint32_t wr = g_hw_rx_wr;
        if ((uint32_t)(wr - g_hw_rx_rd) < HW_RING_FRAMES) {
            uint32_t idx = wr & HW_RING_MASK;
            g_hw_rx_l[idx] = l;
            g_hw_rx_r[idx] = r;
            g_hw_rx_wr = wr + 1u;
        } else {
            g_cstats.rx_overruns++;
        }
        g_cstats.rx_frames++;
    }

    for (int iter = 0; iter < 12; iter++) {
        uint32_t tfr = I2S1_TFR1;
        uint32_t used = ((tfr >> 16) - tfr) & 0x3Fu;
        if (used > HW_TX_FIFO_MAX_WORDS) break;
        int32_t sl = 0, sr = 0;
        if (g_test_tone_mode >= 3u && g_test_tone_mode <= 8u) {
            int32_t tri = tx_scale(next_tri_440(&g_isr_phase));
            sl = tri; sr = tri;
            if (g_test_tone_mode == 4u || g_test_tone_mode == 8u) { sr = 0; }
            else if (g_test_tone_mode == 7u)                      { sl = 0; }
            else if (g_test_tone_mode == 5u)                      { sr = -tri; }
            uint32_t rd = g_hw_tx_rd;
            if (g_hw_tx_wr != rd) g_hw_tx_rd = rd + 1u;
        } else {
            uint32_t rd = g_hw_tx_rd;
            if (g_hw_tx_wr != rd) {
                uint32_t idx = rd & HW_RING_MASK;
                sl = g_hw_tx_l[idx];
                sr = g_hw_tx_r[idx];
                g_hw_tx_rd = rd + 1u;
            } else {
                g_cstats.tx_underruns++;
            }
        }
        uint32_t ul = (uint32_t)sl, ur = (uint32_t)sr;
        I2S1_TDR0 = ul; I2S1_TDR1 = ul; I2S1_TDR2 = ul; I2S1_TDR3 = ul;
        I2S1_TDR0 = ur; I2S1_TDR1 = ur; I2S1_TDR2 = ur; I2S1_TDR3 = ur;
        g_cstats.tx_frames++;
    }
}
#endif

static __attribute__((noinline)) void codec_reset_rings(void) {
    __asm__ volatile("cpsid i" ::: "memory");
#if CODEC_USE_EDMA
    memset(g_dma_tx, 0, sizeof(g_dma_tx));
    __asm__ volatile("dsb" ::: "memory");
    codec_sync_dma();
#else
    memset(g_hw_tx_l, 0, sizeof(g_hw_tx_l));
    memset(g_hw_tx_r, 0, sizeof(g_hw_tx_r));
#endif
    g_hw_rx_rd = g_hw_rx_wr;
    g_hw_tx_wr = g_hw_tx_rd + HW_TX_TARGET_FRAMES;
    g_cstats.rx_overruns = 0;
    g_cstats.tx_underruns = 0;
    g_cstats.last_adc_l_pk = 0;
    g_cstats.last_adc_r_pk = 0;
    __asm__ volatile("cpsie i" ::: "memory");
}

int codec_init(void) {
    memset(&g_cstats, 0, sizeof(g_cstats));
    g_hw_rx_wr = g_hw_rx_rd = 0;
    g_hw_tx_wr = g_hw_tx_rd = 0;
    g_dc_xl1 = g_dc_yl1 = g_dc_xr1 = g_dc_yr1 = 0.0f;
    ik129_dualgain_reset(&g_dualgain);
    g_tx_vol_q15 = 0x8000;
    g_ik129_boost_gain = 1.0f;
    g_ik129_adc_pad  = 0xFFu;
    g_pcm_page       = 0u;

    /* GPIO_B0_00 (Main Out / PCM1789 reset) stays undriven here: its board pull-down keeps it muted
     * until codec_unmute, which drives it only on a confirmed TONEX Pedal. */
    IOMUXC_SW_MUX_CTL_PAD_GPIO_AD_B0_03 = 0x15u;
    IOMUXC_SW_PAD_CTL_PAD_GPIO_AD_B0_03 = 0x010B0u;
    GPIO1_DR   |=  (1u << 3);
    GPIO1_GDIR |=  (1u << 3);

    CCM_CSCDR2 = (CCM_CSCDR2 & ~((0x3Fu << 19) | (1u << 18))) | (1u << 18);
    IOMUXC_SW_MUX_CTL_PAD_GPIO_B0_04 = 0x12u; IOMUXC_SW_PAD_CTL_PAD_GPIO_B0_04 = 0x0D8B0u;
    IOMUXC_SW_MUX_CTL_PAD_GPIO_B0_05 = 0x12u; IOMUXC_SW_PAD_CTL_PAD_GPIO_B0_05 = 0x0D8B0u;
    IOMUXC_LPI2C2_SCL_SELECT_INPUT = 1u;
    IOMUXC_LPI2C2_SDA_SELECT_INPUT = 1u;
    IOMUXC_SW_MUX_CTL_PAD_GPIO_AD_B1_07 = 0x11u; IOMUXC_SW_PAD_CTL_PAD_GPIO_AD_B1_07 = 0x0D8B0u;
    IOMUXC_SW_MUX_CTL_PAD_GPIO_AD_B1_06 = 0x11u; IOMUXC_SW_PAD_CTL_PAD_GPIO_AD_B1_06 = 0x0D8B0u;
    IOMUXC_LPI2C3_SCL_SELECT_INPUT = 2u;
    IOMUXC_LPI2C3_SDA_SELECT_INPUT = 2u;
    ik129_lpi2c_cfg(&IMXRT_LPI2C2);
    ik129_lpi2c_cfg(&IMXRT_LPI2C3);

    /* Audio PLL4: 786.432 MHz / 128 = 6.144 MHz (128 fS) MCLK on GPIO_B0_13. */
    CCM_ANALOG_PLL_AUDIO_NUM   = 768u;
    CCM_ANALOG_PLL_AUDIO_DENOM = 1000u;
    CCM_ANALOG_MISC2 &= ~((1u << 15) | (1u << 23));
    CCM_ANALOG_PLL_AUDIO = CCM_ANALOG_PLL_AUDIO_ENABLE |
                           CCM_ANALOG_PLL_AUDIO_POST_DIV_SELECT(2) |
                           CCM_ANALOG_PLL_AUDIO_DIV_SELECT(32);
    for (int t = 0; t < 200000; t++) {
        if (CCM_ANALOG_PLL_AUDIO & CCM_ANALOG_PLL_AUDIO_LOCK) {
            g_cstats.pll_locked = 1u;
            break;
        }
    }
    CCM_CSCMR1 = (CCM_CSCMR1 & ~CCM_CSCMR1_SAI1_CLK_SEL_MASK) | CCM_CSCMR1_SAI1_CLK_SEL(2);
    CCM_CS1CDR = (CCM_CS1CDR & ~0x1FFu) | (7u << 6) | 15u;
    IOMUXC_GPR_GPR1 |= (1u << 19);

    I2S1_TCSR = 0; I2S1_RCSR = 0;
    I2S1_TCSR = I2S_TCSR_SR | I2S_TCSR_FR;
    I2S1_RCSR = I2S_RCSR_SR | I2S_RCSR_FR;
    I2S1_TCSR = 0; I2S1_RCSR = 0;

    const uint32_t PAD_IO = 0x10B0u;
    IOMUXC_SW_MUX_CTL_PAD_GPIO_B0_13 = 0x03u; IOMUXC_SW_PAD_CTL_PAD_GPIO_B0_13 = PAD_IO;
    IOMUXC_SW_MUX_CTL_PAD_GPIO_B0_14 = 0x13u; IOMUXC_SW_PAD_CTL_PAD_GPIO_B0_14 = PAD_IO;
    IOMUXC_SW_MUX_CTL_PAD_GPIO_B0_15 = 0x13u; IOMUXC_SW_PAD_CTL_PAD_GPIO_B0_15 = PAD_IO;
    IOMUXC_SW_MUX_CTL_PAD_GPIO_B1_00 = 0x13u; IOMUXC_SW_PAD_CTL_PAD_GPIO_B1_00 = PAD_IO;
    IOMUXC_SW_MUX_CTL_PAD_GPIO_B1_01 = 0x03u; IOMUXC_SW_PAD_CTL_PAD_GPIO_B1_01 = PAD_IO;
    IOMUXC_SW_MUX_CTL_PAD_GPIO_B0_12 = 0x03u; IOMUXC_SW_PAD_CTL_PAD_GPIO_B0_12 = PAD_IO;
    IOMUXC_SW_MUX_CTL_PAD_GPIO_B0_11 = 0x03u; IOMUXC_SW_PAD_CTL_PAD_GPIO_B0_11 = PAD_IO;
    IOMUXC_SW_MUX_CTL_PAD_GPIO_B0_10 = 0x03u; IOMUXC_SW_PAD_CTL_PAD_GPIO_B0_10 = PAD_IO;
    IOMUXC_SAI1_RX_BCLK_SELECT_INPUT  = 2u;
    IOMUXC_SAI1_RX_SYNC_SELECT_INPUT  = 2u;
    IOMUXC_SAI1_RX_DATA0_SELECT_INPUT = 2u;

    I2S1_RCR1 = 1u;
    I2S1_RCR2 = I2S_RCR2_SYNC(0) | I2S_RCR2_MSEL(1) | I2S_RCR2_BCP | I2S_RCR2_BCD | I2S_RCR2_DIV(0);
    I2S1_RCR3 = I2S_RCR3_RCE;
    I2S1_RCR4 = I2S_RCR4_FCONT | I2S_RCR4_FRSZ(1) | I2S_RCR4_SYWD(31) | I2S_RCR4_MF | I2S_RCR4_FSE | I2S_RCR4_FSP | I2S_RCR4_FSD;
    I2S1_RCR5 = I2S_RCR5_WNW(31) | I2S_RCR5_W0W(31) | I2S_RCR5_FBT(31);
    I2S1_RMR  = 0u;

#if CODEC_USE_EDMA
    I2S1_TCR1 = 2u; /* trigger eDMA ch1 whenever TX FIFO <= 2 words (keeps FIFO at 2..4 words = 1..2 frames) */
#else
    I2S1_TCR1 = 16u;
#endif
    I2S1_TCR2 = I2S_TCR2_SYNC(1) | I2S_TCR2_BCP;
    I2S1_TCR3 = (0x0Fu << 16);
    I2S1_TCR4 = I2S_TCR4_FCONT | I2S_TCR4_FRSZ(1) | I2S_TCR4_SYWD(31) | I2S_TCR4_MF | I2S_TCR4_FSE | I2S_TCR4_FSP;
    I2S1_TCR5 = I2S_TCR5_WNW(31) | I2S_TCR5_W0W(31) | I2S_TCR5_FBT(31);
    I2S1_TMR  = 0u;

    /* Program PCM186x routing/format + optional MCP4451 Main Out L/R (NACK-safe on revisions without 0x2C). */
    int ok = ik129_lpi2c_write_reg(&IMXRT_LPI2C2, IK129_PCM186X_ADDR, 0x00u, 0x00u);
    static const uint8_t k_pcm_init[][2] = {
        { 0x05u, 0x86u }, { 0x06u, 0x50u }, { 0x07u, 0x50u },
        { 0x08u, 0x42u }, { 0x09u, 0x42u }, { 0x0Bu, 0x44u },
        { 0x20u, 0x01u }, { 0x70u, 0x70u }, { 0x71u, 0x30u },
    };
    for (unsigned i = 0; ok && i < sizeof(k_pcm_init) / sizeof(k_pcm_init[0]); i++) {
        uint8_t cur = 0xFFu;
        if (!ik129_lpi2c_read_reg(&IMXRT_LPI2C2, IK129_PCM186X_ADDR, k_pcm_init[i][0], &cur) ||
            cur != k_pcm_init[i][1]) {
            ok &= ik129_lpi2c_write_reg(&IMXRT_LPI2C2, IK129_PCM186X_ADDR, k_pcm_init[i][0], k_pcm_init[i][1]);
        }
    }
    int pga1_ok = ik129_lpi2c_write_reg(&IMXRT_LPI2C2, IK129_PCM186X_ADDR, 0x01u, 0x00u);
    int pga2_ok = ik129_lpi2c_write_reg(&IMXRT_LPI2C2, IK129_PCM186X_ADDR, 0x02u, 0x00u);
    if (pga1_ok && pga2_ok) g_ik129_adc_pad = 0u;
    ok &= (pga1_ok && pga2_ok);

    /* Board check: the PCM1863 reads back its page register (0) at 0x4A. The hardware LPI2C reports a
     * NACK or a stuck bus as a failed transfer, so on any other pedal this stays 0: no unmute, no
     * MCP4451, no front panel, no DIN MIDI, no flash writes (main.c, board_ik129.c). */
    {
        uint8_t page = 0xFFu;
        if (ik129_lpi2c_read_reg(&IMXRT_LPI2C2, IK129_PCM186X_ADDR, 0x00u, &page) && page == 0x00u) {
            g_board_confirmed = 1u;
        }
    }
    if (g_board_confirmed) {
        int a = ik129_mcp4451_write(2u, 237u);
        int b = ik129_mcp4451_write(3u, 237u);
        g_board_variant = (a && b) ? 2u : 1u;
    }

    __asm__ volatile("cpsid i" ::: "memory");
#if CODEC_USE_EDMA
    memset(g_dma_rx, 0, sizeof(g_dma_rx));
    memset(g_dma_tx, 0, sizeof(g_dma_tx));
    g_hw_rx_wr = 0; g_hw_rx_rd = 0;
    g_hw_tx_rd = 0; g_hw_tx_wr = HW_TX_TARGET_FRAMES;

    CCM_CCGR5 |= CCM_CCGR5_DMA(CCM_CCGR_ON);
    /* Grant eDMA (bus master 2) full trusted/buffered privilege across all AIPS bridges (SAI1 is on AIPSTZ4). */
    AIPSTZ1_MPR = 0x77777777u;
    AIPSTZ2_MPR = 0x77777777u;
    AIPSTZ3_MPR = 0x77777777u;
    AIPSTZ4_MPR = 0x77777777u;
    AIPSTZ4_OPACR  = 0u; AIPSTZ4_OPACR1 = 0u; AIPSTZ4_OPACR2 = 0u;
    AIPSTZ4_OPACR3 = 0u; AIPSTZ4_OPACR4 = 0u;

    for (uint32_t ch = 0; ch < 5u; ch++) {
        DMA_CERQ = DMA_CERQ_CERQ(ch);
        DMA_CERR = DMA_CERR_CERR(ch);
        DMA_CDNE = DMA_CDNE_CDNE(ch);
    }
    DMAMUX_CHCFG0 = 0u;
    DMAMUX_CHCFG1 = 0u;
    DMAMUX_CHCFG2 = 0u;
    DMAMUX_CHCFG3 = 0u;
    DMAMUX_CHCFG4 = 0u;
    /* Fixed priority (ERCA=0): DCHPRI[n]=n gives Ch4 > Ch3 > Ch2 > Ch1 > Ch0 so the linked
     * TX chain Ch1->Ch2->Ch3->Ch4 always finishes all 4 TDR lanes before Ch1 can re-arbitrate. */
    DMA_DCHPRI0  = 0u;  DMA_DCHPRI1  = 1u;  DMA_DCHPRI2  = 2u;  DMA_DCHPRI3  = 3u;
    DMA_DCHPRI4  = 4u;  DMA_DCHPRI5  = 5u;  DMA_DCHPRI6  = 6u;  DMA_DCHPRI7  = 7u;
    DMA_DCHPRI8  = 8u;  DMA_DCHPRI9  = 9u;  DMA_DCHPRI10 = 10u; DMA_DCHPRI11 = 11u;
    DMA_DCHPRI12 = 12u; DMA_DCHPRI13 = 13u; DMA_DCHPRI14 = 14u; DMA_DCHPRI15 = 15u;
    DMA_CR = DMA_CR_GRP1PRI;

    /* Ch 0: SAI1 RX (I2S1_RDR0 -> g_dma_rx[256][2], 2048 B circular ring via DLASTSGA, 2 words/request) */
    DMA_TCD0_SADDR = (const void *)&I2S1_RDR0;
    DMA_TCD0_SOFF = 0;
    DMA_TCD0_ATTR = (uint16_t)(DMA_TCD_ATTR_SSIZE(DMA_TCD_ATTR_SIZE_32BIT) |
                               DMA_TCD_ATTR_DSIZE(DMA_TCD_ATTR_SIZE_32BIT));
    DMA_TCD0_NBYTES_MLNO = 8u;
    DMA_TCD0_SLAST = 0;
    DMA_TCD0_DADDR = (void *)g_dma_rx;
    DMA_TCD0_DOFF = 4;
    DMA_TCD0_CITER_ELINKNO = (uint16_t)HW_RING_FRAMES;
    DMA_TCD0_DLASTSGA = -(int32_t)sizeof(g_dma_rx);
    DMA_TCD0_CSR = 0u;
    DMA_TCD0_BITER_ELINKNO = (uint16_t)HW_RING_FRAMES;

    /* Ch 1..4: SAI1 TX 4-lane lockstep chain (g_dma_tx[256][2] -> I2S1_TDR0..3, 0 CPU cycles, 0 extra RAM) */
    static volatile uint32_t *const k_tdr[4] = {
        &I2S1_TDR0, &I2S1_TDR1, &I2S1_TDR2, &I2S1_TDR3
    };
    for (uint32_t lane = 0; lane < 4u; lane++) {
        uint32_t ch = lane + 1u;
        IMXRT_DMA_TCD[ch].SADDR = (const void *)g_dma_tx;
        IMXRT_DMA_TCD[ch].SOFF = 4;
        IMXRT_DMA_TCD[ch].ATTR = (uint16_t)(DMA_TCD_ATTR_SSIZE(DMA_TCD_ATTR_SIZE_32BIT) |
                                            DMA_TCD_ATTR_DSIZE(DMA_TCD_ATTR_SIZE_32BIT));
        IMXRT_DMA_TCD[ch].NBYTES_MLNO = 8u;
        IMXRT_DMA_TCD[ch].SLAST = -(int32_t)sizeof(g_dma_tx);
        IMXRT_DMA_TCD[ch].DADDR = (void *)k_tdr[lane];
        IMXRT_DMA_TCD[ch].DOFF = 0;
        IMXRT_DMA_TCD[ch].DLASTSGA = 0;
        if (lane < 3u) {
            uint16_t link_it = (uint16_t)(DMA_TCD_CITER_ELINKYES_ELINK |
                                          DMA_TCD_CITER_ELINKYES_LINKCH(ch + 1u) |
                                          DMA_TCD_CITER_ELINKYES_CITER(HW_RING_FRAMES));
            IMXRT_DMA_TCD[ch].CITER_ELINKYES = link_it;
            IMXRT_DMA_TCD[ch].BITER_ELINKYES = link_it;
            IMXRT_DMA_TCD[ch].CSR = (uint16_t)(DMA_TCD_CSR_MAJORELINK |
                                               DMA_TCD_CSR_MAJORLINKCH(ch + 1u));
        } else {
            IMXRT_DMA_TCD[ch].CITER_ELINKNO = (uint16_t)HW_RING_FRAMES;
            IMXRT_DMA_TCD[ch].BITER_ELINKNO = (uint16_t)HW_RING_FRAMES;
            IMXRT_DMA_TCD[ch].CSR = (uint16_t)DMA_TCD_CSR_BWC(2); /* let AIPS clear FRF before Ch1 re-arbitrates */
        }
    }

    DMAMUX_CHCFG0 = DMAMUX_CHCFG_ENBL | DMAMUX_SOURCE_SAI1_RX;
    DMAMUX_CHCFG1 = DMAMUX_CHCFG_ENBL | DMAMUX_SOURCE_SAI1_TX;
    __asm__ volatile("dsb" ::: "memory");
    DMA_SERQ = DMA_SERQ_SERQ(0);
    DMA_SERQ = DMA_SERQ_SERQ(1);

    I2S1_TCSR = I2S_TCSR_FR;
    I2S1_RCSR = I2S_RCSR_FR;
    for (int i = 0; i < 4; i++) {
        I2S1_TDR0 = 0u; I2S1_TDR1 = 0u; I2S1_TDR2 = 0u; I2S1_TDR3 = 0u;
    }
    I2S1_TCSR = I2S_TCSR_TE | I2S_TCSR_FRDE;
    I2S1_RCSR = I2S_RCSR_RE | I2S_RCSR_BCE | I2S_RCSR_FRDE;
#else
    memset(g_hw_tx_l, 0, sizeof(g_hw_tx_l));
    memset(g_hw_tx_r, 0, sizeof(g_hw_tx_r));
    g_hw_rx_wr = 0; g_hw_rx_rd = 0;
    g_hw_tx_rd = 0; g_hw_tx_wr = 0;

    board_irq_attach(IRQ_SAI1, sai1_isr, 0x20u);

    for (int i = 0; i < 8; i++) {
        I2S1_TDR0 = 0u; I2S1_TDR1 = 0u; I2S1_TDR2 = 0u; I2S1_TDR3 = 0u;
    }
    I2S1_TCSR = I2S_TCSR_TE;
    I2S1_RCSR = I2S_RCSR_RE | I2S_RCSR_BCE | I2S_RCSR_FRIE;

    NVIC_ICPR1_REG = (1u << (IRQ_SAI1 - 32));
    NVIC_ISER1_REG = (1u << (IRQ_SAI1 - 32));
#endif
    __asm__ volatile("cpsie i" ::: "memory");

    int locked = 0;
    for (int i = 0; i < 40; i++) {
        board_delay_ms(15);
        uint8_t st = 0u, err = 0xFFu;
        if (ik129_lpi2c_read_reg(&IMXRT_LPI2C2, IK129_PCM186X_ADDR, 0x72u, &st) &&
            ik129_lpi2c_read_reg(&IMXRT_LPI2C2, IK129_PCM186X_ADDR, 0x75u, &err) &&
            ((st & 0x0Fu) == 0x0Fu) && err == 0x00u) {
            locked = 1;
            break;
        }
    }
    g_cstats.i2c_ok = (uint32_t)(ok && locked);
    g_pcm_reg_cached = 0u;
    if (g_board_confirmed) {
        for (uint8_t r = 0u; r < 21u; r++) {
            uint8_t rv = 0xEEu;
            (void)ik129_lpi2c_read_reg(&IMXRT_LPI2C2, IK129_PCM186X_ADDR, r, &rv);
            g_pcm_reg_cache[r] = rv;
        }
        g_pcm_reg_cached = 1u;
    }

#if CODEC_USE_EDMA
    g_edma_paused = 0u;
#endif
    codec_reset_rings();
    return (ok && locked) ? 1 : 0;
}

void codec_unmute(void) {
    if (!g_board_confirmed) return; /* not a TONEX Pedal: stay muted, drive nothing */
    /* GPIO_B0_00 HIGH enables Main Out / PCM1789 reset release; GPIO_AD_B0_03 LOW enables Headphone Out. */
    IOMUXC_SW_MUX_CTL_PAD_GPIO_B0_00 = 0x15u;
    IOMUXC_SW_PAD_CTL_PAD_GPIO_B0_00 = 0x010B0u;
    GPIO2_DR   |=  (1u << 0);
    GPIO2_GDIR |=  (1u << 0);
    /* Wait past PCM1789 reset release (3846 SCKI = 0.63 ms @ 6.144 MHz), then force SRDA=Single
     * so 128 fS keeps the 19/fS quad filter with x64 modulator OSR (20 kHz noise-free BW). */
    board_delay_ms(10);
    (void)ik129_lpi2c_write_reg(&IMXRT_LPI2C2, IK129_PCM1789_ADDR, 0x10u, 0xC1u);
    codec_reset_rings();
    GPIO1_DR &= ~(1u << 3);
}

int codec_board_confirmed(void) {
    return g_board_confirmed ? 1 : 0;
}

uint8_t codec_board_variant(void) {
    return g_board_variant;
}

uint32_t codec_rx_available(void) {
#if CODEC_USE_EDMA
    if (g_edma_paused) return 0u;
    codec_sync_dma();
#endif
    return g_hw_rx_wr - g_hw_rx_rd;
}

void codec_read_48(float out_l[DSP_BLOCK_SIZE], float out_r[DSP_BLOCK_SIZE]) {
    static const float SCALE = 1.0f / 2147483648.0f;
#if CODEC_USE_EDMA
    codec_sync_dma();
#endif
    uint32_t wr = g_hw_rx_wr;
    uint32_t rd = g_hw_rx_rd;
    uint32_t avail = wr - rd;
    int32_t tx_diff = (int32_t)(g_hw_tx_wr - g_hw_tx_rd);
    uint32_t tx_used = (tx_diff > 0) ? (uint32_t)tx_diff : 0u;
    if (codec_rx_should_trim(avail, tx_used, (uint32_t)DSP_BLOCK_SIZE, HW_TX_TARGET_FRAMES)) {
        rd = wr - (uint32_t)DSP_BLOCK_SIZE;
    }

    float xl1 = g_dc_xl1, yl1 = g_dc_yl1;
    float xr1 = g_dc_xr1, yr1 = g_dc_yr1;
    int32_t pk_l = g_cstats.last_adc_l_pk;
    int32_t pk_r = g_cstats.last_adc_r_pk;
    for (int i = 0; i < DSP_BLOCK_SIZE; i++) {
        int32_t il = 0, ir = 0;
        if (wr != rd) {
            uint32_t idx = rd & HW_RING_MASK;
#if CODEC_USE_EDMA
            il = g_dma_rx[idx * 2u];
            ir = g_dma_rx[idx * 2u + 1u];
            int32_t al = (il < 0) ? ~il : il;
            int32_t ar = (ir < 0) ? ~ir : ir;
            if (al > pk_l) pk_l = al;
            if (ar > pk_r) pk_r = ar;
#else
            il = g_hw_rx_l[idx];
            ir = g_hw_rx_r[idx];
#endif
            rd++;
        }
        float fl = (float)il * SCALE;
        float fr = (float)ir * SCALE;
        float yl = fl - xl1 + 0.998f * yl1;
        xl1 = fl; yl1 = yl;
        float yr = fr - xr1 + 0.998f * yr1;
        xr1 = fr; yr1 = yr;
        out_l[i] = out_r[i] = ik129_dualgain_step(&g_dualgain, yl, yr);
    }
    g_hw_rx_rd = rd;
    g_cstats.last_adc_l_pk = pk_l;
    g_cstats.last_adc_r_pk = pk_r;
    g_dc_xl1 = xl1; g_dc_yl1 = yl1;
    g_dc_xr1 = xr1; g_dc_yr1 = yr1;
}

static inline int32_t float_to_i32_dac(float x) {
    if (x > 0.999f)  x = 0.999f;
    if (x < -0.999f) x = -0.999f;
    return (int32_t)(x * 2147000000.0f);
}

static inline void tx_push_hw(uint32_t *wr, int32_t sl, int32_t sr) {
    uint32_t idx = (*wr) & HW_RING_MASK;
#if CODEC_USE_EDMA
    g_dma_tx[idx * 2u]      = sl;
    g_dma_tx[idx * 2u + 1u] = sr;
#else
    g_hw_tx_l[idx] = sl;
    g_hw_tx_r[idx] = sr;
#endif
    (*wr)++;
}

void codec_write_48(const float in_l[DSP_BLOCK_SIZE], const float in_r[DSP_BLOCK_SIZE]) {
#if CODEC_USE_EDMA
    if (g_edma_paused) return;
    codec_sync_dma();
#endif
    uint32_t rd = g_hw_tx_rd;
    uint32_t wr = g_hw_tx_wr;
#if CODEC_USE_EDMA
    int32_t tx_diff = (int32_t)(wr - rd);
    if (tx_diff < 0) {
        g_cstats.tx_underruns += (uint32_t)(-tx_diff);
        wr = rd;
        tx_diff = 0;
    }
    uint32_t used = (uint32_t)tx_diff;
#else
    uint32_t used = wr - rd;
#endif
    uint32_t rx_avail = g_hw_rx_wr - g_hw_rx_rd;

    uint32_t excess = codec_rx_underrun_excess(rx_avail, used, (uint32_t)DSP_BLOCK_SIZE, HW_TX_TARGET_FRAMES);
    if (excess > 0u) {
        g_hw_rx_rd += excess;
        rx_avail = g_hw_rx_wr - g_hw_rx_rd;
    }

    uint32_t pad = codec_tx_reprime_frames(rx_avail, used, (uint32_t)DSP_BLOCK_SIZE, HW_TX_TARGET_FRAMES);
    if (pad > 0u) {
        for (uint32_t k = 0; k < pad; k++) tx_push_hw(&wr, 0, 0);
        __asm__ volatile("dmb" ::: "memory");
        g_hw_tx_wr = wr;
        used = (uint32_t)((int32_t)(wr - g_hw_tx_rd) > 0 ? (wr - g_hw_tx_rd) : 0u);
    }

    if (used + (uint32_t)DSP_BLOCK_SIZE >= HW_RING_FRAMES) return;

    const uint8_t tt = g_test_tone_mode;
    if (tt == 1u || tt == 2u) {
        for (int i = 0; i < DSP_BLOCK_SIZE; i++) {
            int32_t tri = next_tri_440(&g_wr_phase);
            if (tt == 1u) tri >>= 2;
            tri = tx_scale(tri);
            tx_push_hw(&wr, tri, tri);
        }
    } else {
        const float boost = g_ik129_boost_gain;
        for (int i = 0; i < DSP_BLOCK_SIZE; i++) {
            tx_push_hw(&wr, float_to_i32_dac(in_l[i] * boost), float_to_i32_dac(in_r[i] * boost));
        }
    }
    /* Publish TX and clamp RX+TX atomically so an underrun during sample conversion cannot leave drift. */
    __asm__ volatile("dsb" ::: "memory");
    __asm__ volatile("cpsid i" ::: "memory");
#if CODEC_USE_EDMA
    codec_sync_dma();
#endif
    g_hw_tx_wr = wr;
    uint32_t rx_a = g_hw_rx_wr - g_hw_rx_rd;
    int32_t  tx_d = (int32_t)(g_hw_tx_wr - g_hw_tx_rd);
    uint32_t tx_u = (tx_d > 0) ? (uint32_t)tx_d : 0u;
    /* Allow 1 frame of eDMA RX/TX phase skew so normal async DMA reads never falsely drop a sample. */
    if (rx_a + tx_u > HW_TX_TARGET_FRAMES + 1u) {
        uint32_t drop = (rx_a + tx_u) - HW_TX_TARGET_FRAMES;
        if (drop > rx_a) drop = rx_a;
        g_hw_rx_rd += drop;
    }
    __asm__ volatile("cpsie i" ::: "memory");
}

uint32_t codec_tx_buffered(void) {
#if CODEC_USE_EDMA
    codec_sync_dma();
    int32_t d = (int32_t)(g_hw_tx_wr - g_hw_tx_rd);
    return (d > 0) ? (uint32_t)d : 0u;
#else
    return g_hw_tx_wr - g_hw_tx_rd;
#endif
}

void codec_set_test_tone(uint8_t mode) {
    g_test_tone_mode = mode;
}

void codec_set_tx_volume(float v) {
    if (v < 0.0f) v = 0.0f;
    if (v > 1.0f) v = 1.0f;
    g_tx_vol_q15 = (int32_t)(v * 32768.0f + 0.5f);
}

void codec_set_hp_boost_steps(uint8_t steps) {
    if (steps > 24u) steps = 24u;
    g_ik129_boost_gain = k_ik129_boost_lin[steps];
}

int codec_set_input_pad(uint8_t pad) {
    /* Hardware analog input pad on TI PCM1863 (signed 7.1 two's complement PGA gain):
     *   pad == 0: 0x00 = 0.0 dB default.
     *   pad != 0: 0xE8 = -12.0 dB.
     * Returns 1 when already matching or both writes succeed; 0 on failure. */
    uint8_t p = pad ? 1u : 0u;
    if (p == g_ik129_adc_pad) return 1;
    if (g_pcm_page != 0u) {
        if (!ik129_lpi2c_write_reg(&IMXRT_LPI2C2, IK129_PCM186X_ADDR, 0x00u, 0x00u)) return 0;
        g_pcm_page = 0u;
        g_pcm_reg_cache[0] = 0u;
    }
    uint8_t reg_val = p ? 0xE8u : 0x00u;
    int ok1 = ik129_lpi2c_write_reg(&IMXRT_LPI2C2, IK129_PCM186X_ADDR, 0x01u, reg_val);
    int ok2 = ik129_lpi2c_write_reg(&IMXRT_LPI2C2, IK129_PCM186X_ADDR, 0x02u, reg_val);
    if (ok1) g_pcm_reg_cache[0x01u] = reg_val;
    if (ok2) g_pcm_reg_cache[0x02u] = reg_val;
    if (ok1 && ok2) {
        g_ik129_adc_pad = p;
        g_dualgain.s_ll = g_dualgain.s_lh = g_dualgain.s_hh = 0.0f;
        g_dualgain.cal_n = 0u;
        g_dualgain.holdoff = IK129_DG_CAL_HOLDOFF;
        return 1;
    }
    if (ok1 || ok2) g_ik129_adc_pad = 0xFFu; /* partial write: force full retry */
    return 0;
}

void codec_set_adc_gain_step(uint8_t step) {
    /* Delegate to codec_set_input_pad so no stale caller can overwrite active pad state. */
    (void)step;
    (void)codec_set_input_pad((g_ik129_adc_pad == 1u) ? 1u : 0u);
}

int codec_i2c_write(uint8_t reg, uint8_t val) {
    int r = ik129_lpi2c_write_reg(&IMXRT_LPI2C2, IK129_PCM186X_ADDR, reg, val);
    if (r) {
        if (reg == 0x00u) {
            g_pcm_page = val;
            g_pcm_reg_cache[0] = val;
        } else if (g_pcm_page == 0u && reg < 21u) {
            g_pcm_reg_cache[reg] = val;
        }
    }
    return r;
}

int codec_i2c_read(uint8_t reg, uint8_t *val_out) {
    if (g_pcm_reg_cached && g_pcm_page == 0u && reg < 21u) {
        if (val_out) *val_out = g_pcm_reg_cache[reg];
        return 1;
    }
    return ik129_lpi2c_read_reg(&IMXRT_LPI2C2, IK129_PCM186X_ADDR, reg, val_out);
}

void codec_reset_adc_peaks(void) {
    g_cstats.last_adc_l_pk = 0;
    g_cstats.last_adc_r_pk = 0;
}

void codec_pause_for_flash(void) {
#if CODEC_USE_EDMA
    g_edma_paused = 1u;
    memset(g_dma_tx, 0, sizeof(g_dma_tx));
    __asm__ volatile("dsb" ::: "memory");
#endif
}

void codec_resume_after_flash(void) {
#if CODEC_USE_EDMA
    g_edma_paused = 0u;
    codec_reset_rings();
#endif
}
void codec_restore_i2c_pins(void) {}

void codec_shutdown(void) {
    GPIO2_DR &= ~(1u << 0);
    GPIO1_DR |=  (1u << 3);
    board_delay_ms(20);
    __asm__ volatile("cpsid i" ::: "memory");
#if CODEC_USE_EDMA
    for (uint32_t ch = 0; ch < 5u; ch++) DMA_CERQ = DMA_CERQ_CERQ(ch);
    DMAMUX_CHCFG0 = 0u;
    DMAMUX_CHCFG1 = 0u;
    DMAMUX_CHCFG2 = 0u;
    DMAMUX_CHCFG3 = 0u;
    DMAMUX_CHCFG4 = 0u;
#else
    NVIC_ICER1_REG = (1u << (IRQ_SAI1 - 32));
#endif
    I2S1_TCSR = 0;
    I2S1_RCSR = 0;
}

const codec_stats_t *codec_stats(void) {
    return &g_cstats;
}
