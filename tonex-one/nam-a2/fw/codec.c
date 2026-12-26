#ifndef CODEC_OSR
#define CODEC_OSR 1u
#endif
#ifndef CODEC_HIIR_ORDER
#define CODEC_HIIR_ORDER 6u
#endif
#ifndef CODEC_USE_EDMA
#define CODEC_USE_EDMA 1
#endif

#include "codec.h"
#include "codec_hiir.h"
#include "codec_ring_guard.h"
#include "cold.h"
#include "board.h"
#include "sdram.h"
#include "../deps/imxrt.h"
#include <stddef.h>

extern void *memset(void *dst, int c, size_t n);

/* NVIC & SCB registers for Cortex-M7 vector table relocation */
#define SCB_VTOR_REG   (*(volatile uint32_t *)0xE000ED08u)
#define NVIC_ISER1_REG (*(volatile uint32_t *)0xE000E104u)
#define NVIC_ICER1_REG (*(volatile uint32_t *)0xE000E184u)
#define NVIC_ICPR1_REG (*(volatile uint32_t *)0xE000E284u)
#define NVIC_IPR_BASE  ((volatile uint8_t  *)0xE000E400u)

#define HW_RING_FRAMES      256u
#define HW_RING_MASK        (HW_RING_FRAMES - 1u)
#ifdef DSP_RUNTIME_AUDIO_MODE
static volatile uint32_t g_codec_osr           = 4u;
static volatile uint32_t g_hw_tx_target_frames = 48u;
static volatile uint32_t g_hw_tx_target_hw     = 192u;
static uint8_t           g_codec_inited        = 0u;
#define ACTIVE_OSR             (g_codec_osr)
#define ACTIVE_TX_TARGET_FR    (g_hw_tx_target_frames)
#define ACTIVE_TX_TARGET_HW    (g_hw_tx_target_hw)
#else
#ifndef HW_TX_TARGET_FRAMES
#if DSP_BLOCK_SIZE <= 12
#define HW_TX_TARGET_FRAMES 48u
#elif DSP_BLOCK_SIZE <= 24
#define HW_TX_TARGET_FRAMES ((uint32_t)(DSP_BLOCK_SIZE * 3u))
#else
#define HW_TX_TARGET_FRAMES 144u
#endif
#endif
#define HW_TX_TARGET_HW        (HW_TX_TARGET_FRAMES * (uint32_t)CODEC_OSR)
#define ACTIVE_OSR             ((uint32_t)CODEC_OSR)
#define ACTIVE_TX_TARGET_FR    ((uint32_t)HW_TX_TARGET_FRAMES)
#define ACTIVE_TX_TARGET_HW    ((uint32_t)HW_TX_TARGET_HW)
#endif

#if CODEC_USE_EDMA
_Static_assert((HW_RING_FRAMES & (HW_RING_FRAMES - 1u)) == 0u, "HW_RING_FRAMES must be power of 2");
_Static_assert(HW_RING_FRAMES <= 256u, "eDMA CITER is 9-bit and ring mask assumes <= 256");
#ifndef DSP_RUNTIME_AUDIO_MODE
_Static_assert(HW_TX_TARGET_HW + (uint32_t)DSP_BLOCK_SIZE * (uint32_t)CODEC_OSR < HW_RING_FRAMES, "TX target + block exceeds eDMA ring");
#else
_Static_assert(48u * 4u + 12u * 4u < HW_RING_FRAMES, "Low-Latency TX target + block exceeds eDMA ring");
_Static_assert(144u * 1u + 48u * 1u < HW_RING_FRAMES, "High-Headroom TX target + block exceeds eDMA ring");
#endif
/* Circular TDM128 eDMA rings in DTCM (hardware D-cache bypass, no MPU/USBDMA changes).
 * 256 frames x 4 words x 4 bytes = 4096 B each. */
static int32_t g_dma_rx[HW_RING_FRAMES][4] __attribute__((section(".dtcm"), aligned(32)));
static int32_t g_dma_tx[HW_RING_FRAMES][4] __attribute__((section(".dtcm"), aligned(32)));
#else
/* Lock-free SPSC hardware audio rings in DTCM */
static int32_t g_hw_rx_l[HW_RING_FRAMES] __attribute__((section(".dtcm")));
static int32_t g_hw_rx_r[HW_RING_FRAMES] __attribute__((section(".dtcm")));
static int32_t g_hw_tx_l[HW_RING_FRAMES] __attribute__((section(".dtcm")));
static int32_t g_hw_tx_r[HW_RING_FRAMES] __attribute__((section(".dtcm")));
#endif
static volatile uint32_t g_hw_rx_wr __attribute__((section(".dtcm")));
static volatile uint32_t g_hw_rx_rd __attribute__((section(".dtcm")));
static volatile uint32_t g_hw_tx_wr __attribute__((section(".dtcm")));
static volatile uint32_t g_hw_tx_rd __attribute__((section(".dtcm")));
static int32_t g_rx_r_prev __attribute__((section(".dtcm")));
static int32_t g_tx_r_prev __attribute__((section(".dtcm")));

static codec_stats_t g_cstats __attribute__((section(".dtcm")));
static volatile uint8_t g_test_tone_mode __attribute__((section(".dtcm")));
#if CODEC_USE_EDMA
static volatile uint8_t g_edma_paused __attribute__((section(".dtcm")));
static uint32_t g_dma_last_cyc __attribute__((section(".dtcm")));
#else
static uint32_t g_isr_phase __attribute__((section(".dtcm")));
#endif
static uint32_t g_wr_phase  __attribute__((section(".dtcm")));

/* Software TX volume scalar, Q15 fixed-point (0x8000 = unity). Set from volume knob. */
static volatile int32_t g_tx_vol_q15 __attribute__((section(".dtcm"))) = 0x8000;

__attribute__((section(".itcm")))
static inline int32_t tx_scale(int32_t s) {
    return (int32_t)(((int64_t)s * (int64_t)g_tx_vol_q15) >> 15);
}

/* 1-pole DC blockers (~15 Hz @ 48 kHz post-decimation) for hardware ADC L & R */
static float g_dc_xl1 = 0.0f, g_dc_yl1 = 0.0f;
static float g_dc_xr1 = 0.0f, g_dc_yr1 = 0.0f;

#if defined(DSP_RUNTIME_AUDIO_MODE) || (CODEC_OSR >= 2u)
/* Dual RX HIIR chains so L/R group delay matches identically for hdr_adc. */
static hiir_s1_t g_rx_s1_l __attribute__((section(".dtcm")));
static hiir_s1_t g_rx_s1_r __attribute__((section(".dtcm")));
static hiir_s1_t g_tx_s1_l __attribute__((section(".dtcm")));
static hiir_s1_t g_tx_s1_r __attribute__((section(".dtcm")));
#if defined(DSP_RUNTIME_AUDIO_MODE) || (CODEC_OSR == 4u)
static hiir_s2_t g_rx_s2_l __attribute__((section(".dtcm")));
static hiir_s2_t g_rx_s2_r __attribute__((section(".dtcm")));
static hiir_s2_t g_tx_s2_l __attribute__((section(".dtcm")));
static hiir_s2_t g_tx_s2_r __attribute__((section(".dtcm")));
#endif
#endif

static void delay_us_600(uint32_t us) {
    uint32_t s = board_cycles();
    uint32_t c = us * 600u;
    while ((uint32_t)(board_cycles() - s) < c) __asm__ volatile("nop");
}

/* Set while QSPI backup/verify owns SD_B1_10/11 (shared with this I2C). */
static volatile uint8_t g_flash_op_lock = 0u;
static uint8_t g_ak_reg_cache[21];
static uint8_t g_ak_reg_cached = 0u;

/* Open-drain bit-banged I2C on confirmed LPI2C2 pins: SCL = GPIO_SD_B1_11, SDA = GPIO_SD_B1_10 */
static inline void scl_hi(void) { GPIO3_GDIR &= ~(1u << 11); }
static inline void scl_lo(void) { GPIO3_DR &= ~(1u << 11); GPIO3_GDIR |= (1u << 11); }
static inline void sda_hi(void) { GPIO3_GDIR &= ~(1u << 10); }
static inline void sda_lo(void) { GPIO3_DR &= ~(1u << 10); GPIO3_GDIR |= (1u << 10); }
static inline int  sda_rd(void) { return (GPIO3_PSR & (1u << 10)) ? 1 : 0; }
static inline void bbd(void)    { delay_us_600(2); } /* ~160 kHz Fast-Mode I2C (AK4619VN max 400 kHz) */

__attribute__((optimize("Os")))
static int i2c_write_byte(uint8_t byte) {
    for (int i = 7; i >= 0; i--) {
        if ((byte >> i) & 1u) sda_hi(); else sda_lo();
        bbd(); scl_hi(); bbd(); scl_lo(); bbd();
    }
    sda_hi(); bbd(); scl_hi(); bbd();
    int nack = sda_rd();
    scl_lo(); bbd();
    return nack ? 0 : 1;
}

__attribute__((optimize("Os")))
static int i2c_write_reg(uint8_t addr7, uint8_t reg, uint8_t val) {
    if (g_flash_op_lock) return 0; /* SD_B1_10/11 owned by QSPI hold - do not bit-bang */
    sda_hi(); scl_hi(); bbd();
    sda_lo(); bbd();
    scl_lo(); bbd();
    int ok = i2c_write_byte((uint8_t)(addr7 << 1)) &&
             i2c_write_byte(reg) &&
             i2c_write_byte(val);
    sda_lo(); bbd(); scl_hi(); bbd(); sda_hi(); bbd();
    if (ok && addr7 == 0x10u && reg < 21u) g_ak_reg_cache[reg] = val;
    return ok;
}

__attribute__((optimize("Os")))
static int i2c_probe(uint8_t addr7) {
    if (g_flash_op_lock) return 0;
    sda_hi(); scl_hi(); bbd();
    sda_lo(); bbd();
    scl_lo(); bbd();
    int ack = i2c_write_byte((uint8_t)(addr7 << 1));
    sda_lo(); bbd(); scl_hi(); bbd(); sda_hi(); bbd();
    return ack;
}

static uint8_t g_board_confirmed = 0u;

__attribute__((optimize("Os")))
static int i2c_read_reg(uint8_t addr7, uint8_t reg, uint8_t *val_out) {
    if (g_flash_op_lock) return 0;
    sda_hi(); scl_hi(); bbd();
    sda_lo(); bbd(); scl_lo(); bbd();
    if (!i2c_write_byte((uint8_t)(addr7 << 1)) || !i2c_write_byte(reg)) {
        sda_lo(); bbd(); scl_hi(); bbd(); sda_hi(); bbd();
        return 0;
    }
    sda_hi(); bbd(); scl_hi(); bbd();
    sda_lo(); bbd(); scl_lo(); bbd();
    if (!i2c_write_byte((uint8_t)((addr7 << 1) | 1u))) {
        sda_lo(); bbd(); scl_hi(); bbd(); sda_hi(); bbd();
        return 0;
    }
    uint8_t v = 0;
    sda_hi();
    for (int i = 7; i >= 0; i--) {
        bbd(); scl_hi(); bbd();
        if (sda_rd()) v |= (uint8_t)(1u << i);
        scl_lo();
    }
    sda_hi(); bbd(); scl_hi(); bbd(); scl_lo(); bbd();
    sda_lo(); bbd(); scl_hi(); bbd(); sda_hi(); bbd();
    if (val_out) *val_out = v;
    return 1;
}

/* Centered symmetric 440 Hz triangle wave in [-0x60000000, +0x60000000] (~0.75 FS) */
__attribute__((section(".itcm")))
static inline int32_t next_tri_440(uint32_t *phase_ptr) {
    uint32_t ph = *phase_ptr + 39370534u;
    *phase_ptr = ph;
    int32_t tri = (int32_t)(ph >> 1);
    if (ph & 0x80000000u) tri = 0x7FFFFFFF - tri;
    tri -= 0x20000000;
    return (tri >> 1) * 3;
}

#if CODEC_USE_EDMA
__attribute__((section(".itcm")))
__attribute__((section(".itcm"), noinline))
static void codec_sync_dma(void) {
    uint32_t now_cyc = board_cycles();
    uint32_t dt_cyc = now_cyc - g_dma_last_cyc;
    g_dma_last_cyc = now_cyc;
#ifdef DSP_RUNTIME_AUDIO_MODE
    const uint32_t wrap_cyc = (ACTIVE_OSR == 4u)
        ? (((uint32_t)HW_RING_FRAMES * 3125u) - 60000u)
        : (((uint32_t)HW_RING_FRAMES * 12500u) - 60000u);
#else
    const uint32_t wrap_cyc = (((uint32_t)HW_RING_FRAMES * 12500u) / (uint32_t)CODEC_OSR) - 60000u;
#endif
    if (dt_cyc >= wrap_cyc) {
        memset(g_dma_tx, 0, sizeof(g_dma_tx));
        g_tx_r_prev = 0;
        __asm__ volatile("dsb" ::: "memory");
        uint32_t rx_pos = (((uintptr_t)DMA_TCD0_DADDR - (uintptr_t)g_dma_rx) >> 4) & HW_RING_MASK;
        uint32_t tx_pos = (((uintptr_t)DMA_TCD1_SADDR - (uintptr_t)g_dma_tx) >> 4) & HW_RING_MASK;
        g_hw_rx_wr = g_hw_rx_rd = rx_pos;
        g_hw_tx_rd = tx_pos;
        g_hw_tx_wr = tx_pos + ACTIVE_TX_TARGET_HW;
        g_cstats.rx_overruns++;
        g_cstats.tx_underruns++;
        return;
    }
    uint32_t rx_pos = (((uintptr_t)DMA_TCD0_DADDR - (uintptr_t)g_dma_rx) >> 4) & HW_RING_MASK;
    uint32_t tx_pos = (((uintptr_t)DMA_TCD1_SADDR - (uintptr_t)g_dma_tx) >> 4) & HW_RING_MASK;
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
__attribute__((section(".itcm")))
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
        if (words < 4u) break;
        int32_t l = (int32_t)I2S1_RDR0;
        (void)I2S1_RDR0;
        int32_t r = (int32_t)I2S1_RDR0;
        (void)I2S1_RDR0;
        int32_t al = (l < 0) ? ~l : l;
        int32_t ar = (r < 0) ? ~r : r;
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
    for (int iter = 0; iter < 8; iter++) {
        uint32_t tfr = I2S1_TFR0;
        uint32_t used = ((tfr >> 16) - tfr) & 0x3Fu;
        if (used > 20u) break;
        int32_t sl = 0, sr = 0;
        if (g_test_tone_mode >= 3u && g_test_tone_mode <= 8u) {
            int32_t tri = tx_scale(next_tri_440(&g_isr_phase));
            sl = tri; sr = tri;
            if (g_test_tone_mode == 4u || g_test_tone_mode == 8u) sr = 0;
            else if (g_test_tone_mode == 7u) sl = 0;
            else if (g_test_tone_mode == 5u) sr = -tri;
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
        I2S1_TDR0 = (uint32_t)(-g_tx_r_prev);
        I2S1_TDR0 = (uint32_t)( sl);
        I2S1_TDR0 = (uint32_t)(-sl);
        I2S1_TDR0 = (uint32_t)( sr);
        g_tx_r_prev = sr;
        g_cstats.tx_frames++;
    }
}
#endif

static __attribute__((noinline)) void codec_reset_rings(void) {
    __asm__ volatile("cpsid i" ::: "memory");
#if CODEC_USE_EDMA
    memset(g_dma_tx, 0, sizeof(g_dma_tx));
    g_rx_r_prev = 0;
    g_tx_r_prev = 0;
    g_dma_last_cyc = board_cycles();
    __asm__ volatile("dsb" ::: "memory");
    codec_sync_dma();
#else
    memset(g_hw_tx_l, 0, sizeof(g_hw_tx_l));
    memset(g_hw_tx_r, 0, sizeof(g_hw_tx_r));
    g_rx_r_prev = 0;
    g_tx_r_prev = 0;
#endif
    g_hw_rx_rd = g_hw_rx_wr;
    g_hw_tx_wr = g_hw_tx_rd + ACTIVE_TX_TARGET_HW;
    g_cstats.rx_overruns = 0;
    g_cstats.tx_underruns = 0;
    g_cstats.last_adc_l_pk = 0;
    g_cstats.last_adc_r_pk = 0;
    __asm__ volatile("cpsie i" ::: "memory");
}

static uint8_t g_last_dac_reg  = 0x18u; /* default 0.0 dB */
static uint8_t g_last_adc_reg  = 0xFFu; /* unknown until startup PGA writes succeed */
static uint8_t g_codec_unmuted = 0u;

static void codec_write_dac_vol(uint8_t reg_val) {
    (void)i2c_write_reg(0x10u, 0x0Eu, reg_val);
    (void)i2c_write_reg(0x10u, 0x0Fu, reg_val);
    (void)i2c_write_reg(0x10u, 0x10u, reg_val);
    (void)i2c_write_reg(0x10u, 0x11u, reg_val);
}

static void codec_clear_filters(void) {
    g_rx_r_prev = 0;
    g_tx_r_prev = 0;
    g_dc_xl1 = g_dc_yl1 = g_dc_xr1 = g_dc_yr1 = 0.0f;
#if defined(DSP_RUNTIME_AUDIO_MODE) || (CODEC_OSR >= 2u)
    memset(&g_rx_s1_l, 0, sizeof(g_rx_s1_l));
    memset(&g_rx_s1_r, 0, sizeof(g_rx_s1_r));
    memset(&g_tx_s1_l, 0, sizeof(g_tx_s1_l));
    memset(&g_tx_s1_r, 0, sizeof(g_tx_s1_r));
#if defined(DSP_RUNTIME_AUDIO_MODE) || (CODEC_OSR == 4u)
    memset(&g_rx_s2_l, 0, sizeof(g_rx_s2_l));
    memset(&g_rx_s2_r, 0, sizeof(g_rx_s2_r));
    memset(&g_tx_s2_l, 0, sizeof(g_tx_s2_l));
    memset(&g_tx_s2_r, 0, sizeof(g_tx_s2_r));
#endif
#endif
}

__attribute__((optimize("Os")))
static void codec_config_sai_and_start(uint32_t osr) {
    CCM_CSCMR1 = (CCM_CSCMR1 & ~CCM_CSCMR1_SAI1_CLK_SEL_MASK) | CCM_CSCMR1_SAI1_CLK_SEL(2);
    if (osr == 4u) {
        /* SAI1 MCLK = 786.432 / 32 = 24.576 MHz (128fs @ 192 kHz).
         * SAI2 root = 786.432 / 16 = 49.152 MHz -> MCLK2 -> SAI1 BCLK = 24.576 MHz (TDM128 @ 192 kHz). */
        CCM_CS1CDR = (CCM_CS1CDR & ~0x1FFu) | (3u << 6) | 7u;
        CCM_CCGR5 |= CCM_CCGR5_SAI2(3);
        CCM_CSCMR1 = (CCM_CSCMR1 & ~CCM_CSCMR1_SAI2_CLK_SEL_MASK) | CCM_CSCMR1_SAI2_CLK_SEL(2);
        CCM_CS2CDR = (CCM_CS2CDR & ~(CCM_CS2CDR_SAI2_CLK_PRED_MASK | CCM_CS2CDR_SAI2_CLK_PODF_MASK)) |
                     CCM_CS2CDR_SAI2_CLK_PRED(1) | CCM_CS2CDR_SAI2_CLK_PODF(7);
        IOMUXC_GPR_GPR1 = (IOMUXC_GPR_GPR1 & ~(IOMUXC_GPR_GPR1_SAI1_MCLK1_SEL_MASK | IOMUXC_GPR_GPR1_SAI1_MCLK2_SEL_MASK)) |
                          IOMUXC_GPR_GPR1_SAI1_MCLK_DIR |
                          IOMUXC_GPR_GPR1_SAI1_MCLK1_SEL(0) |
                          IOMUXC_GPR_GPR1_SAI1_MCLK2_SEL(1);
    } else if (osr == 2u) {
        /* SAI1 MCLK = 786.432 / 32 = 24.576 MHz (256fs @ 96 kHz), BCLK = 12.288 MHz (TDM128 @ 96 kHz). */
        CCM_CS1CDR = (CCM_CS1CDR & ~0x1FFu) | (3u << 6) | 7u;
        IOMUXC_GPR_GPR1 |= IOMUXC_GPR_GPR1_SAI1_MCLK_DIR;
    } else {
        /* SAI1 MCLK = 786.432 / 64 = 12.288 MHz (256fs @ 48 kHz), BCLK = 6.144 MHz (TDM128 @ 48 kHz). */
        CCM_CS1CDR = (CCM_CS1CDR & ~0x1FFu) | (3u << 6) | 15u;
        IOMUXC_GPR_GPR1 = (IOMUXC_GPR_GPR1 & ~(IOMUXC_GPR_GPR1_SAI1_MCLK1_SEL_MASK | IOMUXC_GPR_GPR1_SAI1_MCLK2_SEL_MASK)) |
                          IOMUXC_GPR_GPR1_SAI1_MCLK_DIR;
    }

#ifdef TONEX_ONE_PLUS
    /* R0/1, 50 MHz, slow slew: avoids 24.576 MHz harmonic desense of the CYBT-343026-01 BLE radio. */
    const uint32_t PAD_IO = (1u << 3);
#else
    const uint32_t PAD_IO = (osr == 4u) ? ((6u << 3) | (3u << 6) | 1u) : ((6u << 3) | (2u << 6));
#endif
    IOMUXC_SW_MUX_CTL_PAD_GPIO_B0_13 = 3u; IOMUXC_SW_PAD_CTL_PAD_GPIO_B0_13 = PAD_IO;

    /* Start SAI1 full-duplex TDM128 clocks FIRST (never stop BCLK/LRCK after RSTN=1). */
    I2S1_TCSR = 0; I2S1_RCSR = 0;
    I2S1_TCSR = I2S_TCSR_SR | I2S_TCSR_FR;
    I2S1_RCSR = I2S_RCSR_SR | I2S_RCSR_FR;
    I2S1_TCSR = 0; I2S1_RCSR = 0;

    IOMUXC_SW_MUX_CTL_PAD_GPIO_B0_14 = 0x13u; IOMUXC_SW_PAD_CTL_PAD_GPIO_B0_14 = PAD_IO;
    IOMUXC_SW_MUX_CTL_PAD_GPIO_B0_15 = 0x13u; IOMUXC_SW_PAD_CTL_PAD_GPIO_B0_15 = PAD_IO;
    IOMUXC_SW_MUX_CTL_PAD_GPIO_B1_00 = 0x13u; IOMUXC_SW_PAD_CTL_PAD_GPIO_B1_00 = (1u << 16) | (1u << 12) | (1u << 13);
    IOMUXC_SW_MUX_CTL_PAD_GPIO_B1_01 = 0x03u; IOMUXC_SW_PAD_CTL_PAD_GPIO_B1_01 = PAD_IO;
    IOMUXC_SAI1_RX_BCLK_SELECT_INPUT  = 2u;
    IOMUXC_SAI1_RX_SYNC_SELECT_INPUT  = 2u;
    IOMUXC_SAI1_RX_DATA0_SELECT_INPUT = 2u;

#if CODEC_USE_EDMA
    I2S1_RCR1 = 3u; /* trigger eDMA ch0 whenever >= 4 words (1 TDM128 frame) arrive */
#else
    I2S1_RCR1 = 7u;
#endif
    I2S1_RCR2 = I2S_RCR2_SYNC(0) | ((osr == 4u) ? I2S_RCR2_MSEL(2) : I2S_RCR2_MSEL(1)) |
                I2S_RCR2_BCP | I2S_RCR2_BCD | I2S_RCR2_DIV(0);
    I2S1_RCR3 = I2S_RCR3_RCE;
    I2S1_RCR4 = I2S_RCR4_FCONT | I2S_RCR4_FRSZ(3) | I2S_RCR4_SYWD(31) | I2S_RCR4_MF | I2S_RCR4_FSE | I2S_RCR4_FSD;
    I2S1_RCR5 = I2S_RCR5_WNW(31) | I2S_RCR5_W0W(31) | I2S_RCR5_FBT(31);
    I2S1_RMR  = 0;

#if CODEC_USE_EDMA
    I2S1_TCR1 = 4u; /* trigger eDMA ch1 when TX FIFO has space for >= 1 TDM128 frame */
#else
    I2S1_TCR1 = 16u;
#endif
    I2S1_TCR2 = I2S_TCR2_SYNC(1) | I2S_TCR2_BCP;
    I2S1_TCR3 = I2S_TCR3_TCE;
    I2S1_TCR4 = I2S_TCR4_FCONT | I2S_TCR4_FRSZ(3) | I2S_TCR4_SYWD(31) | I2S_TCR4_MF | I2S_TCR4_FSE;
    I2S1_TCR5 = I2S_TCR5_WNW(31) | I2S_TCR5_W0W(31) | I2S_TCR5_FBT(31);
    I2S1_TMR  = 0;

    __asm__ volatile("cpsid i" ::: "memory");
#if CODEC_USE_EDMA
    memset(g_dma_rx, 0, sizeof(g_dma_rx));
    memset(g_dma_tx, 0, sizeof(g_dma_tx));
    g_hw_rx_wr = 0; g_hw_rx_rd = 0;
    g_hw_tx_rd = 0; g_hw_tx_wr = ACTIVE_TX_TARGET_HW;
    g_edma_paused = 0u;

    CCM_CCGR5 |= CCM_CCGR5_DMA(CCM_CCGR_ON);
    AIPSTZ1_MPR = 0x77777777u;
    AIPSTZ2_MPR = 0x77777777u;
    AIPSTZ3_MPR = 0x77777777u;
    AIPSTZ4_MPR = 0x77777777u;
    AIPSTZ4_OPACR  = 0u; AIPSTZ4_OPACR1 = 0u; AIPSTZ4_OPACR2 = 0u;
    AIPSTZ4_OPACR3 = 0u; AIPSTZ4_OPACR4 = 0u;

    DMA_CERQ = DMA_CERQ_CERQ(0);
    DMA_CERQ = DMA_CERQ_CERQ(1);
    DMA_CERR = DMA_CERR_CERR(0);
    DMA_CERR = DMA_CERR_CERR(1);
    DMA_CDNE = DMA_CDNE_CDNE(0);
    DMA_CDNE = DMA_CDNE_CDNE(1);
    DMAMUX_CHCFG0 = 0u;
    DMAMUX_CHCFG1 = 0u;
    DMA_DCHPRI0 = 0u;
    DMA_DCHPRI1 = 1u;
    DMA_CR = DMA_CR_GRP1PRI;

    /* Ch 0: SAI1 RX (I2S1_RDR0 -> g_dma_rx[256][4], 4 words/TDM128 frame) */
    DMA_TCD0_SADDR = (const void *)&I2S1_RDR0;
    DMA_TCD0_SOFF = 0;
    DMA_TCD0_ATTR = (uint16_t)(DMA_TCD_ATTR_SSIZE(DMA_TCD_ATTR_SIZE_32BIT) |
                               DMA_TCD_ATTR_DSIZE(DMA_TCD_ATTR_SIZE_32BIT));
    DMA_TCD0_NBYTES_MLNO = 16u;
    DMA_TCD0_SLAST = 0;
    DMA_TCD0_DADDR = (void *)g_dma_rx;
    DMA_TCD0_DOFF = 4;
    DMA_TCD0_CITER_ELINKNO = (uint16_t)HW_RING_FRAMES;
    DMA_TCD0_DLASTSGA = -(int32_t)sizeof(g_dma_rx);
    DMA_TCD0_CSR = 0u;
    DMA_TCD0_BITER_ELINKNO = (uint16_t)HW_RING_FRAMES;

    /* Ch 1: SAI1 TX (g_dma_tx[256][4] -> I2S1_TDR0, 4 words/TDM128 frame) */
    DMA_TCD1_SADDR = (const void *)g_dma_tx;
    DMA_TCD1_SOFF = 4;
    DMA_TCD1_ATTR = (uint16_t)(DMA_TCD_ATTR_SSIZE(DMA_TCD_ATTR_SIZE_32BIT) |
                               DMA_TCD_ATTR_DSIZE(DMA_TCD_ATTR_SIZE_32BIT));
    DMA_TCD1_NBYTES_MLNO = 16u;
    DMA_TCD1_SLAST = -(int32_t)sizeof(g_dma_tx);
    DMA_TCD1_DADDR = (void *)&I2S1_TDR0;
    DMA_TCD1_DOFF = 0;
    DMA_TCD1_CITER_ELINKNO = (uint16_t)HW_RING_FRAMES;
    DMA_TCD1_DLASTSGA = 0;
    DMA_TCD1_CSR = (uint16_t)DMA_TCD_CSR_BWC(2);
    DMA_TCD1_BITER_ELINKNO = (uint16_t)HW_RING_FRAMES;

    DMAMUX_CHCFG0 = DMAMUX_CHCFG_ENBL | DMAMUX_SOURCE_SAI1_RX;
    DMAMUX_CHCFG1 = DMAMUX_CHCFG_ENBL | DMAMUX_SOURCE_SAI1_TX;
    __asm__ volatile("dsb" ::: "memory");
    DMA_SERQ = DMA_SERQ_SERQ(0);
    DMA_SERQ = DMA_SERQ_SERQ(1);

    I2S1_TCSR = I2S_TCSR_FR;
    I2S1_RCSR = I2S_RCSR_FR;
    for (int i = 0; i < 8; i++) I2S1_TDR0 = 0u;
    I2S1_TCSR = I2S_TCSR_TE | I2S_TCSR_FRDE;
    I2S1_RCSR = I2S_RCSR_RE | I2S_RCSR_BCE | I2S_RCSR_FRDE;
#else
    memset(g_hw_tx_l, 0, sizeof(g_hw_tx_l));
    memset(g_hw_tx_r, 0, sizeof(g_hw_tx_r));
    g_hw_rx_wr = 0; g_hw_rx_rd = 0;
    g_hw_tx_rd = 0; g_hw_tx_wr = 0;

    board_irq_attach(IRQ_SAI1, sai1_isr, 0x20u);

    for (int i = 0; i < 16; i++) I2S1_TDR0 = 0u;
    I2S1_TCSR = I2S_TCSR_TE;
    I2S1_RCSR = I2S_RCSR_RE | I2S_RCSR_BCE | I2S_RCSR_FRIE;

    NVIC_ICPR1_REG = (1u << (IRQ_SAI1 - 32));
    NVIC_IPR_BASE[IRQ_SAI1] = 0x20u;
    NVIC_ISER1_REG = (1u << (IRQ_SAI1 - 32));
#endif
    __asm__ volatile("cpsie i" ::: "memory");
}

__attribute__((optimize("Os")))
int codec_init(void) {
#ifdef DSP_RUNTIME_AUDIO_MODE
    if (g_codec_osr != 1u && g_codec_osr != 4u) {
        g_codec_osr           = 4u;
        g_hw_tx_target_frames = 48u;
        g_hw_tx_target_hw     = 192u;
    }
#endif
    memset(&g_cstats, 0, sizeof(g_cstats));
    g_hw_rx_wr = g_hw_rx_rd = 0;
    g_hw_tx_wr = g_hw_tx_rd = 0;
    g_last_adc_reg = 0xFFu;
    codec_clear_filters();

    /* 1. Hold 1/4" Output Anti-Pop Mute ON, AK4619VN PDN LOW, split-rail power ON. */
    IOMUXC_SW_MUX_CTL_PAD_GPIO_AD_B0_03 = 0x15u;
    IOMUXC_SW_PAD_CTL_PAD_GPIO_AD_B0_03 = (4u << 3);
    GPIO1_DR   |= (1u << 3);
    GPIO1_GDIR |= (1u << 3);

    IOMUXC_SW_MUX_CTL_PAD_GPIO_B1_04 = 0x15u;
    IOMUXC_SW_PAD_CTL_PAD_GPIO_B1_04 = (4u << 3);
    GPIO2_DR   &= ~(1u << 20);
    GPIO2_GDIR |= (1u << 20);

    IOMUXC_SW_MUX_CTL_PAD_GPIO_AD_B0_00 = 0x15u;
    IOMUXC_SW_PAD_CTL_PAD_GPIO_AD_B0_00 = (4u << 3);
    GPIO1_DR   |= (1u << 0);
    GPIO1_GDIR |= (1u << 0);

    board_delay_ms(20);

    /* 2. Lock Audio PLL4 to 786.432 MHz. */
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
    const uint32_t osr = ACTIVE_OSR;
    codec_config_sai_and_start(osr);
    board_delay_ms(15);

    /* 4. Release AK4619VN PDN (GPIO_B1_04 HIGH) and let it stabilize */
    GPIO2_DR |= (1u << 20);
    GPIO2_GDIR |= (1u << 20);
    board_delay_ms(15);

    /* 4b. Configure AK4619VN over bit-banged I2C (SCL = SD_B1_11, SDA = SD_B1_10) */
    const uint32_t PAD_I2C = (1u << 16) | (3u << 14) | (1u << 13) | (1u << 12) | (1u << 11) | (2u << 3);
    scl_hi(); sda_hi();
    IOMUXC_SW_MUX_CTL_PAD_GPIO_SD_B1_11 = 0x15u; IOMUXC_SW_PAD_CTL_PAD_GPIO_SD_B1_11 = PAD_I2C;
    IOMUXC_SW_MUX_CTL_PAD_GPIO_SD_B1_10 = 0x15u; IOMUXC_SW_PAD_CTL_PAD_GPIO_SD_B1_10 = PAD_I2C;
    delay_us_600(50);

    int ok = 1;
    ok &= i2c_write_reg(0x10, 0x00, 0x00); /* RSTN=0, standby during setup */
    ok &= i2c_write_reg(0x10, 0x01, (osr == 4u) ? 0xADu : 0xACu); /* SDOPH=1 for BICK > 12.288 MHz (#175) */
    ok &= i2c_write_reg(0x10, 0x02, 0x1C); /* SLOT=1, 32-bit DAC, 24-bit ADC */
    ok &= i2c_write_reg(0x10, 0x03, (osr == 4u) ? 0x04u : (osr == 2u) ? 0x01u : 0x00u);
    int adc1_ok = i2c_write_reg(0x10, 0x04, 0x22);
    int adc2_ok = i2c_write_reg(0x10, 0x05, 0x22);
    if (adc1_ok && adc2_ok) g_last_adc_reg = 0x22u;
    ok &= (adc1_ok && adc2_ok);
    ok &= i2c_write_reg(0x10, 0x06, 0x30);
    ok &= i2c_write_reg(0x10, 0x07, 0x30);
    ok &= i2c_write_reg(0x10, 0x0A, 0x22); /* Short-Delay Sharp Roll-off */
    ok &= i2c_write_reg(0x10, 0x0B, 0x00); /* Differential analog input */
    ok &= i2c_write_reg(0x10, 0x0D, 0x00); /* ADC unmuted, HPF enabled */
    g_codec_unmuted = 0u;
    g_last_dac_reg  = 0x18u;
    ok &= i2c_write_reg(0x10, 0x0E, 0x90);
    ok &= i2c_write_reg(0x10, 0x0F, 0x90);
    ok &= i2c_write_reg(0x10, 0x10, 0x90);
    ok &= i2c_write_reg(0x10, 0x11, 0x90);
    ok &= i2c_write_reg(0x10, 0x12, 0x04); /* TDM128 stereo routing */
    ok &= i2c_write_reg(0x10, 0x13, 0x05); /* De-emphasis OFF */
    ok &= i2c_write_reg(0x10, 0x14, 0x0A); /* DAC unmuted, short-delay sharp roll-off */
    ok &= i2c_write_reg(0x10, 0x00, 0x36); /* PMAD1/2 + PMDA1/2 ON, RSTN=0 */
    board_delay_ms(10);
    ok &= i2c_write_reg(0x10, 0x00, 0x37); /* Release RSTN=1 while SAI1 clocks run continuously */
    g_cstats.i2c_ok = (uint32_t)ok;

#ifdef TONEX_ONE_PLUS
    if (i2c_probe(0x10) && !i2c_probe(0x7F) && sdram_ok() && sdram_is_32mb()) g_board_confirmed = 1u;
#else
    if (i2c_probe(0x10) && !i2c_probe(0x7F) && !(sdram_ok() && sdram_is_32mb())) g_board_confirmed = 1u;
#endif

    g_ak_reg_cached = 0u;
    if (g_board_confirmed) {
        for (uint8_t r = 0u; r < 21u; r++) {
            uint8_t rv = 0xEEu;
            (void)i2c_read_reg(0x10u, r, &rv);
            g_ak_reg_cache[r] = rv;
        }
        g_ak_reg_cached = 1u;
    }

    board_delay_ms(50);
#if CODEC_USE_EDMA
    g_dma_last_cyc = board_cycles();
#endif
    codec_reset_rings();
#ifdef DSP_RUNTIME_AUDIO_MODE
    g_codec_inited = 1u;
#endif
    return ok;
}

int codec_board_confirmed(void) {
    return g_board_confirmed ? 1 : 0;
}

uint8_t codec_board_variant(void) {
    return 0u;
}

COLD_TEXT void codec_i2c_scan(uint32_t map[4]) {
    for (uint8_t a = 0x08u; a <= 0x77u; a++) {
        if (i2c_probe(a)) map[a >> 5] |= 1u << (a & 31u);
    }
}

__attribute__((optimize("Os")))
void codec_unmute(void) {
    GPIO1_DR &= ~(1u << 3);
    board_delay_ms(8);
    uint8_t target = g_last_dac_reg;
    uint8_t v = 0x78u;
    while (v > target) {
        codec_write_dac_vol(v);
        board_delay_ms(2);
        v = (v > (uint8_t)(target + 6u)) ? (uint8_t)(v - 6u) : target;
    }
    codec_write_dac_vol(target);
    codec_reset_rings();
    g_codec_unmuted = 1u;
}

uint32_t codec_rx_available(void) {
#if CODEC_USE_EDMA
    if (g_edma_paused) return 0u;
    codec_sync_dma();
#endif
#ifdef DSP_RUNTIME_AUDIO_MODE
    uint32_t diff = g_hw_rx_wr - g_hw_rx_rd;
    return (ACTIVE_OSR == 4u) ? (diff >> 2) : diff;
#else
    return (g_hw_rx_wr - g_hw_rx_rd) / (uint32_t)CODEC_OSR;
#endif
}

static inline __attribute__((always_inline)) void rx_pop_lr(
    uint32_t *rd_p, uint32_t wr, int32_t *pk_l, int32_t *pk_r, float *fl_out, float *fr_out) {
    static const float SCALE = 1.0f / 2147483648.0f;
    uint32_t rd = *rd_p;
    int32_t il = 0, ir = 0;
    if (wr != rd) {
        uint32_t idx = rd & HW_RING_MASK;
#if CODEC_USE_EDMA
        il = g_dma_rx[idx][0]; /* Slot 0: ADC1L */
        ir = g_dma_rx[idx][2]; /* Slot 2: ADC1R */
#else
        il = g_hw_rx_l[idx];
        ir = g_hw_rx_r[idx];
#endif
        *rd_p = rd + 1u;
    }
    /* Delay ADC1R (Slot 2) by exactly 1 HW TDM128 frame (5.2 us @ 192 kHz) to align
     * with ADC1L (Slot 0, which SAI1 delivers 1 HW frame behind ADC1R). */
    int32_t ir_al = g_rx_r_prev;
    g_rx_r_prev = ir;
    int32_t al = (il < 0) ? ~il : il;
    int32_t ar = (ir_al < 0) ? ~ir_al : ir_al;
    if (al > *pk_l) *pk_l = al;
    if (ar > *pk_r) *pk_r = ar;
    *fl_out = (float)il * SCALE;
    *fr_out = (float)ir_al * SCALE;
}

__attribute__((section(".itcm")))
void codec_read_48(float out_l[DSP_MAX_BLOCK_SIZE], float out_r[DSP_MAX_BLOCK_SIZE]) {
    const int blk = (int)DSP_BLOCK_SIZE;
#if CODEC_USE_EDMA
    if (g_edma_paused) {
        for (int i = 0; i < blk; i++) out_l[i] = out_r[i] = 0.0f;
        return;
    }
    codec_sync_dma();
#endif
    const uint32_t osr = ACTIVE_OSR;
    uint32_t wr = g_hw_rx_wr;
    uint32_t rd = g_hw_rx_rd;
    uint32_t avail = (osr == 4u) ? ((wr - rd) >> 2) : (osr == 2u) ? ((wr - rd) >> 1) : (wr - rd);
    int32_t tx_diff = (int32_t)(g_hw_tx_wr - g_hw_tx_rd);
    uint32_t tx_used = (tx_diff > 0)
        ? ((osr == 4u) ? (((uint32_t)tx_diff + 3u) >> 2) : (osr == 2u) ? (((uint32_t)tx_diff + 1u) >> 1) : (uint32_t)tx_diff)
        : 0u;
    if (codec_rx_should_trim(avail, tx_used, (uint32_t)blk, ACTIVE_TX_TARGET_FR)) {
        rd = wr - (uint32_t)blk * osr;
    }

    float xl1 = g_dc_xl1, yl1 = g_dc_yl1;
    float xr1 = g_dc_xr1, yr1 = g_dc_yr1;
    int32_t pk_l = g_cstats.last_adc_l_pk;
    int32_t pk_r = g_cstats.last_adc_r_pk;
#if defined(DSP_RUNTIME_AUDIO_MODE) || (CODEC_OSR == 4u)
    if (osr == 4u) {
        /* Process L and R in separate passes so each channel's 10 allpass states + coeffs fit
         * entirely inside Cortex-M7's 32 FP registers with zero stack spilling. */
#ifdef DSP_RUNTIME_AUDIO_MODE
        float rl[12 * 4], rr[12 * 4];
        const int n_osr4 = 12;
#else
        float rl[DSP_BLOCK_SIZE * 4], rr[DSP_BLOCK_SIZE * 4];
        const int n_osr4 = DSP_BLOCK_SIZE;
#endif
        for (int k = 0; k < n_osr4 * 4; k++) {
            rx_pop_lr(&rd, wr, &pk_l, &pk_r, &rl[k], &rr[k]);
        }
        {
            hiir_s2_t s2 = g_rx_s2_l;
            hiir_s1_t s1 = g_rx_s1_l;
            for (int i = 0; i < n_osr4; i++) {
                float m0 = hiir_s2_dec(&s2, rl[i * 4 + 0], rl[i * 4 + 1]);
                float m1 = hiir_s2_dec(&s2, rl[i * 4 + 2], rl[i * 4 + 3]);
                float fl = hiir_s1_dec(&s1, m0, m1);
                float yl = fl - xl1 + 0.998f * yl1;
                xl1 = fl; yl1 = yl;
                out_l[i] = yl;
            }
            g_rx_s2_l = s2;
            g_rx_s1_l = s1;
        }
        {
            hiir_s2_t s2 = g_rx_s2_r;
            hiir_s1_t s1 = g_rx_s1_r;
            for (int i = 0; i < n_osr4; i++) {
                float m0 = hiir_s2_dec(&s2, rr[i * 4 + 0], rr[i * 4 + 1]);
                float m1 = hiir_s2_dec(&s2, rr[i * 4 + 2], rr[i * 4 + 3]);
                float fr = hiir_s1_dec(&s1, m0, m1);
                float yr = fr - xr1 + 0.998f * yr1;
                xr1 = fr; yr1 = yr;
                out_r[i] = yr;
            }
            g_rx_s2_r = s2;
            g_rx_s1_r = s1;
        }
    } else
#endif
#if !defined(DSP_RUNTIME_AUDIO_MODE) && (CODEC_OSR == 2u)
    {
        hiir_s1_t s1l = g_rx_s1_l;
        hiir_s1_t s1r = g_rx_s1_r;
        for (int i = 0; i < blk; i++) {
            float l0, r0, l1, r1;
            rx_pop_lr(&rd, wr, &pk_l, &pk_r, &l0, &r0);
            rx_pop_lr(&rd, wr, &pk_l, &pk_r, &l1, &r1);
            float fl = hiir_s1_dec(&s1l, l0, l1);
            float fr = hiir_s1_dec(&s1r, r0, r1);
            float yl = fl - xl1 + 0.998f * yl1;
            xl1 = fl; yl1 = yl;
            float yr = fr - xr1 + 0.998f * yr1;
            xr1 = fr; yr1 = yr;
            out_l[i] = yl;
            out_r[i] = yr;
        }
        g_rx_s1_l = s1l;
        g_rx_s1_r = s1r;
    }
#else
    {
        for (int i = 0; i < blk; i++) {
            float fl, fr;
            rx_pop_lr(&rd, wr, &pk_l, &pk_r, &fl, &fr);
            float yl = fl - xl1 + 0.998f * yl1;
            xl1 = fl; yl1 = yl;
            float yr = fr - xr1 + 0.998f * yr1;
            xr1 = fr; yr1 = yr;
            out_l[i] = yl;
            out_r[i] = yr;
        }
    }
#endif
    __asm__ volatile("dmb" ::: "memory");
    g_hw_rx_rd = rd;
    g_cstats.last_adc_l_pk = pk_l;
    g_cstats.last_adc_r_pk = pk_r;
    g_dc_xl1 = xl1; g_dc_yl1 = yl1;
    g_dc_xr1 = xr1; g_dc_yr1 = yr1;
}

static inline __attribute__((always_inline)) int32_t float_to_i32_dac(float x) {
    if (x > 0.999f)  x = 0.999f;
    if (x < -0.999f) x = -0.999f;
    return (int32_t)(x * 2147000000.0f);
}

static inline __attribute__((always_inline)) void tx_push_hw(uint32_t *wr, int32_t sl, int32_t sr) {
    uint32_t idx = (*wr) & HW_RING_MASK;
#if CODEC_USE_EDMA
    /* Exact 1-sample right-channel slot alignment across consecutive TDM128 frames. */
    g_dma_tx[idx][0] = -g_tx_r_prev;
    g_dma_tx[idx][1] =  sl;
    g_dma_tx[idx][2] = -sl;
    g_dma_tx[idx][3] =  sr;
    g_tx_r_prev = sr;
#else
    g_hw_tx_l[idx] = sl;
    g_hw_tx_r[idx] = sr;
#endif
    (*wr)++;
}

__attribute__((section(".itcm")))
void codec_write_48(const float in_l[DSP_MAX_BLOCK_SIZE], const float in_r[DSP_MAX_BLOCK_SIZE]) {
#if CODEC_USE_EDMA
    if (g_edma_paused) return;
#endif
    const uint8_t  tt     = g_test_tone_mode;
    const uint32_t osr    = ACTIVE_OSR;
    const int      blk    = (int)DSP_BLOCK_SIZE;
    const uint32_t tx_tgt = ACTIVE_TX_TARGET_FR;
    const uint32_t tx_tgt_hw = ACTIVE_TX_TARGET_HW;
#if defined(DSP_RUNTIME_AUDIO_MODE) || (CODEC_OSR == 4u)
    /* Convert L and R in separate register-resident passes BEFORE touching the DMA ring so
     * DMA sync + ring push execute atomically in < 1 us with zero mid-conversion race. */
#ifdef DSP_RUNTIME_AUDIO_MODE
    int32_t tl[12 * 4], tr[12 * 4];
    const int n_osr4 = 12;
#else
    int32_t tl[DSP_BLOCK_SIZE * 4], tr[DSP_BLOCK_SIZE * 4];
    const int n_osr4 = DSP_BLOCK_SIZE;
#endif
    hiir_s1_t tx_s1_l, tx_s1_r;
    hiir_s2_t tx_s2_l, tx_s2_r;
    if (osr == 4u && !(tt >= 1u && tt <= 8u)) {
        tx_s1_l = g_tx_s1_l;
        tx_s2_l = g_tx_s2_l;
        for (int i = 0; i < n_osr4; i++) {
            float m0, m1, y0, y1;
            hiir_s1_int(&tx_s1_l, in_l[i], &m0, &m1);
            hiir_s2_int(&tx_s2_l, m0, &y0, &y1);
            tl[i * 4 + 0] = float_to_i32_dac(y0);
            tl[i * 4 + 1] = float_to_i32_dac(y1);
            hiir_s2_int(&tx_s2_l, m1, &y0, &y1);
            tl[i * 4 + 2] = float_to_i32_dac(y0);
            tl[i * 4 + 3] = float_to_i32_dac(y1);
        }
        tx_s1_r = g_tx_s1_r;
        tx_s2_r = g_tx_s2_r;
        for (int i = 0; i < n_osr4; i++) {
            float m0, m1, y0, y1;
            hiir_s1_int(&tx_s1_r, in_r[i], &m0, &m1);
            hiir_s2_int(&tx_s2_r, m0, &y0, &y1);
            tr[i * 4 + 0] = float_to_i32_dac(y0);
            tr[i * 4 + 1] = float_to_i32_dac(y1);
            hiir_s2_int(&tx_s2_r, m1, &y0, &y1);
            tr[i * 4 + 2] = float_to_i32_dac(y0);
            tr[i * 4 + 3] = float_to_i32_dac(y1);
        }
    }
#endif
#if CODEC_USE_EDMA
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
    uint32_t tx_hw = (uint32_t)tx_diff;
#else
    uint32_t tx_hw = wr - rd;
#endif
    uint32_t rx_hw = g_hw_rx_wr - g_hw_rx_rd;
    uint32_t used = (osr == 4u) ? ((tx_hw + 3u) >> 2) : (osr == 2u) ? ((tx_hw + 1u) >> 1) : tx_hw;
    uint32_t rx_avail = (osr == 4u) ? (rx_hw >> 2) : (osr == 2u) ? (rx_hw >> 1) : rx_hw;

    uint32_t excess = codec_rx_underrun_excess(rx_avail, used, (uint32_t)blk, tx_tgt);
    if (excess > 0u) {
        g_hw_rx_rd += excess * osr;
        rx_hw = g_hw_rx_wr - g_hw_rx_rd;
    }

    uint32_t pipe_frames = (osr == 4u) ? ((rx_hw + tx_hw + 2u) >> 2)
                         : (osr == 2u) ? ((rx_hw + tx_hw + 1u) >> 1)
                         : (rx_hw + tx_hw);
    uint32_t rx_eff = (pipe_frames > used) ? (pipe_frames - used) : 0u;
    uint32_t pad = codec_tx_reprime_frames(rx_eff, used, (uint32_t)blk, tx_tgt);
    if (pad > 0u) {
        uint32_t pad_hw = pad * osr;
        for (uint32_t k = 0; k < pad_hw; k++) tx_push_hw(&wr, 0, 0);
        __asm__ volatile("dmb" ::: "memory");
        g_hw_tx_wr = wr;
    }

    if ((wr - rd) + (uint32_t)blk * osr >= HW_RING_FRAMES) return;

    if (tt >= 1u && tt <= 8u) {
        const uint32_t ph_inc = (osr == 4u) ? (39370534u / 4u) : (osr == 2u) ? (39370534u / 2u) : 39370534u;
        for (int i = 0; i < blk; i++) {
            for (uint32_t k = 0; k < osr; k++) {
                uint32_t ph = g_wr_phase + ph_inc;
                g_wr_phase = ph;
                int32_t tri = (int32_t)(ph >> 1);
                if (ph & 0x80000000u) tri = 0x7FFFFFFF - tri;
                tri -= 0x20000000;
                tri = (tri >> 1) * 3;
                if (tt == 1u) tri >>= 2;
                tri = tx_scale(tri);
                int32_t sl = tri, sr = tri;
                if (tt == 4u || tt == 8u) sr = 0;
                else if (tt == 7u) sl = 0;
                else if (tt == 5u) sr = -tri;
                tx_push_hw(&wr, sl, sr);
            }
        }
    } else {
#if defined(DSP_RUNTIME_AUDIO_MODE) || (CODEC_OSR == 4u)
        if (osr == 4u) {
            g_tx_s1_l = tx_s1_l;
            g_tx_s2_l = tx_s2_l;
            g_tx_s1_r = tx_s1_r;
            g_tx_s2_r = tx_s2_r;
            __asm__ volatile("cpsid i" ::: "memory");
#if CODEC_USE_EDMA
            codec_sync_dma();
            int32_t tx_d0 = (int32_t)(wr - g_hw_tx_rd);
            if (tx_d0 < 0) {
                g_cstats.tx_underruns += (uint32_t)(-tx_d0);
                wr = g_hw_tx_rd;
            } else if ((uint32_t)tx_d0 + (uint32_t)n_osr4 * 4u >= HW_RING_FRAMES) {
                wr = g_hw_tx_rd;
            }
#endif
            for (int k = 0; k < n_osr4 * 4; k++) {
                tx_push_hw(&wr, tl[k], tr[k]);
            }
            __asm__ volatile("dsb" ::: "memory");
            g_hw_tx_wr = wr;
            uint32_t rx_a = g_hw_rx_wr - g_hw_rx_rd;
            int32_t  tx_d = (int32_t)(g_hw_tx_wr - g_hw_tx_rd);
            uint32_t tx_u = (tx_d > 0) ? (uint32_t)tx_d : 0u;
            if (rx_a + tx_u > tx_tgt_hw + 3u) {
                uint32_t excess_hw = (rx_a + tx_u) - tx_tgt_hw;
                uint32_t drop = excess_hw & ~3u;
                if (drop > rx_a) drop = rx_a & ~3u;
                g_hw_rx_rd += drop;
            }
            __asm__ volatile("cpsie i" ::: "memory");
            return;
        }
#endif
#if !defined(DSP_RUNTIME_AUDIO_MODE) && (CODEC_OSR == 2u)
        {
            hiir_s1_t s1l = g_tx_s1_l;
            hiir_s1_t s1r = g_tx_s1_r;
            for (int i = 0; i < blk; i++) {
                float l0, l1, r0, r1;
                hiir_s1_int(&s1l, in_l[i], &l0, &l1);
                hiir_s1_int(&s1r, in_r[i], &r0, &r1);
                tx_push_hw(&wr, float_to_i32_dac(l0), float_to_i32_dac(r0));
                tx_push_hw(&wr, float_to_i32_dac(l1), float_to_i32_dac(r1));
            }
            g_tx_s1_l = s1l;
            g_tx_s1_r = s1r;
        }
#else
        {
            for (int i = 0; i < blk; i++) {
                tx_push_hw(&wr, float_to_i32_dac(in_l[i]), float_to_i32_dac(in_r[i]));
            }
        }
#endif
    }

    __asm__ volatile("dsb" ::: "memory");
    __asm__ volatile("cpsid i" ::: "memory");
#if CODEC_USE_EDMA
    codec_sync_dma();
#endif
    g_hw_tx_wr = wr;
    uint32_t rx_a = g_hw_rx_wr - g_hw_rx_rd;
    int32_t  tx_d = (int32_t)(g_hw_tx_wr - g_hw_tx_rd);
    uint32_t tx_u = (tx_d > 0) ? (uint32_t)tx_d : 0u;
    if (rx_a + tx_u > tx_tgt_hw + ((osr > 1u) ? (osr - 1u) : 1u)) {
        uint32_t excess_hw = (rx_a + tx_u) - tx_tgt_hw;
        uint32_t drop = excess_hw & ~(osr - 1u);
        if (drop > rx_a) drop = rx_a & ~(osr - 1u);
        g_hw_rx_rd += drop;
    }
    __asm__ volatile("cpsie i" ::: "memory");
}

uint32_t codec_tx_buffered(void) {
#if CODEC_USE_EDMA
    codec_sync_dma();
    int32_t d = (int32_t)(g_hw_tx_wr - g_hw_tx_rd);
    if (d <= 0) return 0u;
#ifdef DSP_RUNTIME_AUDIO_MODE
    return (ACTIVE_OSR == 4u) ? ((uint32_t)d >> 2) : (uint32_t)d;
#else
    return (uint32_t)d / (uint32_t)CODEC_OSR;
#endif
#else
    return (g_hw_tx_wr - g_hw_tx_rd) / ACTIVE_OSR;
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
    uint8_t reg_val = (uint8_t)(0x18u - steps);
    if (reg_val == g_last_dac_reg) return;
    g_last_dac_reg = reg_val;
    if (g_codec_unmuted) {
        codec_write_dac_vol(reg_val);
    }
}

int codec_set_input_pad(uint8_t pad) {
    uint8_t reg_val = pad ? 0x00u : 0x22u;
    if (reg_val == g_last_adc_reg) return 1;
    if (g_flash_op_lock != 0u) return 0;
    int ok1 = i2c_write_reg(0x10u, 0x04u, reg_val);
    int ok2 = i2c_write_reg(0x10u, 0x05u, reg_val);
    if (ok1 && ok2) {
        g_last_adc_reg = reg_val;
        return 1;
    }
    if (ok1 || ok2) g_last_adc_reg = 0xFFu;
    return 0;
}

void codec_set_adc_gain_step(uint8_t step) {
    (void)step;
    (void)codec_set_input_pad((g_last_adc_reg == 0x00u) ? 1u : 0u);
}

int codec_i2c_write(uint8_t reg, uint8_t val) {
    return i2c_write_reg(0x10u, reg, val);
}

COLD_TEXT int codec_i2c_read(uint8_t reg, uint8_t *val_out) {
    if (g_ak_reg_cached && reg < 21u) {
        if (val_out) *val_out = g_ak_reg_cache[reg];
        return 1;
    }
    return i2c_read_reg(0x10u, reg, val_out);
}

void codec_reset_adc_peaks(void) {
    g_cstats.last_adc_l_pk = 0;
    g_cstats.last_adc_r_pk = 0;
}

void codec_pause_for_flash(void) {
    g_flash_op_lock = 1u;
#if CODEC_USE_EDMA
    g_edma_paused = 1u;
    memset(g_dma_tx, 0, sizeof(g_dma_tx));
    g_tx_r_prev = 0;
    __asm__ volatile("dsb" ::: "memory");
#else
    __asm__ volatile("cpsid i" ::: "memory");
    NVIC_ICER1_REG = (1u << (IRQ_SAI1 - 32));
    __asm__ volatile("cpsie i" ::: "memory");
#endif
}

void codec_resume_after_flash(void) {
#if CODEC_USE_EDMA
    g_edma_paused = 0u;
    codec_reset_rings();
#else
    __asm__ volatile("cpsid i" ::: "memory");
    NVIC_ISER1_REG = (1u << (IRQ_SAI1 - 32));
    __asm__ volatile("cpsie i" ::: "memory");
#endif
    g_flash_op_lock = 0u;
}

__attribute__((optimize("Os")))
void codec_shutdown(void) {
    g_codec_unmuted = 0u;
    codec_write_dac_vol(0xFFu);
    board_delay_ms(4);
    GPIO1_DR |= (1u << 3);
    board_delay_ms(10);
    __asm__ volatile("cpsid i" ::: "memory");
#if CODEC_USE_EDMA
    DMA_CERQ = DMA_CERQ_CERQ(0);
    DMA_CERQ = DMA_CERQ_CERQ(1);
    DMAMUX_CHCFG0 = 0u;
    DMAMUX_CHCFG1 = 0u;
#else
    NVIC_ICER1_REG = (1u << (IRQ_SAI1 - 32));
#endif
    I2S1_TCSR = 0;
    I2S1_RCSR = 0;
    GPIO2_DR &= ~(1u << 20);
    GPIO1_DR &= ~(1u << 0);
    scl_hi(); sda_hi();
#ifdef TONEX_ONE_PLUS
    GPIO1_GDIR &= ~((1u << 26) | (1u << 27));
    IOMUXC_SW_MUX_CTL_PAD_GPIO_AD_B1_11 = 0u;
    IOMUXC_SW_MUX_CTL_PAD_GPIO_AD_B1_10 = 0u;
#else
    IOMUXC_SW_MUX_CTL_PAD_GPIO_SD_B1_11 = 1u;
    IOMUXC_SW_MUX_CTL_PAD_GPIO_SD_B1_10 = 1u;
#endif
}

void codec_restore_i2c_pins(void) {
    const uint32_t PAD_I2C = (1u << 16) | (3u << 14) | (1u << 13) | (1u << 12) | (1u << 11) | (2u << 3);
    scl_hi(); sda_hi();
    IOMUXC_SW_MUX_CTL_PAD_GPIO_SD_B1_11 = 0x15u; IOMUXC_SW_PAD_CTL_PAD_GPIO_SD_B1_11 = PAD_I2C;
    IOMUXC_SW_MUX_CTL_PAD_GPIO_SD_B1_10 = 0x15u; IOMUXC_SW_PAD_CTL_PAD_GPIO_SD_B1_10 = PAD_I2C;
}

const codec_stats_t *codec_stats(void) {
    return &g_cstats;
}

uint32_t codec_get_osr(void) {
    return ACTIVE_OSR;
}

uint32_t codec_get_tx_target_frames(void) {
    return ACTIVE_TX_TARGET_FR;
}

int codec_is_unmuted(void) {
    return g_codec_unmuted ? 1 : 0;
}

COLD_TEXT int codec_set_audio_mode(uint8_t mode) {
#ifdef DSP_RUNTIME_AUDIO_MODE
    const uint32_t new_osr   = (mode == AUDIO_MODE_HIGH_HEADROOM) ? 1u : 4u;
    const uint32_t new_tx_fr = (mode == AUDIO_MODE_HIGH_HEADROOM) ? 144u : 48u;
    const uint32_t new_tx_hw = new_tx_fr * new_osr;
    if (!g_codec_inited) {
        g_codec_osr           = new_osr;
        g_hw_tx_target_frames = new_tx_fr;
        g_hw_tx_target_hw     = new_tx_hw;
        return 1;
    }
    if (!g_board_confirmed || g_flash_op_lock != 0u) return 0;
    if (g_codec_osr == new_osr && g_hw_tx_target_frames == new_tx_fr) return 1;

    /* Ensure shared SD_B1_10/11 pins are muxed for AK4619VN bit-banged I2C after any QSPI op. */
    codec_restore_i2c_pins();
    delay_us_600(50);

    uint8_t was_unmuted = g_codec_unmuted;
    if (was_unmuted) {
        g_codec_unmuted = 0u;
        codec_write_dac_vol(0x90u);
        board_delay_ms(4);
        GPIO1_DR |= (1u << 3);
        board_delay_ms(6);
    }

    __asm__ volatile("cpsid i" ::: "memory");
#if CODEC_USE_EDMA
    g_edma_paused = 1u;
    DMA_CERQ = DMA_CERQ_CERQ(0);
    DMA_CERQ = DMA_CERQ_CERQ(1);
    DMAMUX_CHCFG0 = 0u;
    DMAMUX_CHCFG1 = 0u;
#else
    NVIC_ICER1_REG = (1u << (IRQ_SAI1 - 32));
#endif
    I2S1_TCSR = 0u;
    I2S1_RCSR = 0u;
    __asm__ volatile("cpsie i" ::: "memory");

    int ok = i2c_write_reg(0x10u, 0x00u, 0x36u); /* RSTN=0 standby */
    g_codec_osr           = new_osr;
    g_hw_tx_target_frames = new_tx_fr;
    g_hw_tx_target_hw     = new_tx_hw;
    codec_clear_filters();

    codec_config_sai_and_start(new_osr);
    board_delay_ms(5);

    uint8_t r01 = (new_osr == 4u) ? 0xADu : 0xACu;
    uint8_t r03 = (new_osr == 4u) ? 0x04u : 0x00u;
    ok &= i2c_write_reg(0x10u, 0x01u, r01);
    ok &= i2c_write_reg(0x10u, 0x03u, r03);
    board_delay_ms(10);
    ok &= i2c_write_reg(0x10u, 0x00u, 0x37u); /* RSTN=1 while SAI1 clocks run continuously */
    board_delay_ms(40);
#if CODEC_USE_EDMA
    g_dma_last_cyc = board_cycles();
#endif
    codec_reset_rings();
    if (ok && was_unmuted) codec_unmute();
    return ok;
#else
    (void)mode;
    return 0;
#endif
}
