#include "codec.h"
#include "codec_ring_guard.h"
#include "cold.h"
#include "board.h"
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
#if DSP_BLOCK_SIZE == 24
#define HW_TX_TARGET_FRAMES 48u
#else
#define HW_TX_TARGET_FRAMES 96u
#endif

/* Lock-free SPSC hardware audio rings in DTCM */
static int32_t  g_hw_rx_l[HW_RING_FRAMES] __attribute__((section(".dtcm")));
static int32_t  g_hw_rx_r[HW_RING_FRAMES] __attribute__((section(".dtcm")));
static volatile uint32_t g_hw_rx_wr __attribute__((section(".dtcm")));
static volatile uint32_t g_hw_rx_rd __attribute__((section(".dtcm")));

static int32_t  g_hw_tx_l[HW_RING_FRAMES] __attribute__((section(".dtcm")));
static int32_t  g_hw_tx_r[HW_RING_FRAMES] __attribute__((section(".dtcm")));
static volatile uint32_t g_hw_tx_wr __attribute__((section(".dtcm")));
static volatile uint32_t g_hw_tx_rd __attribute__((section(".dtcm")));
static int32_t g_tx_r_prev __attribute__((section(".dtcm")));

static codec_stats_t g_cstats __attribute__((section(".dtcm")));
static volatile uint8_t g_test_tone_mode __attribute__((section(".dtcm")));
static uint32_t g_isr_phase __attribute__((section(".dtcm")));
static uint32_t g_wr_phase  __attribute__((section(".dtcm")));

/* Software TX volume scalar, Q15 fixed-point (0x8000 = unity). Set from volume knob.
   Applied to every sample before the SAI1 TX FIFO write — a pure amplitude multiply
   that cannot alter tone/timbre, only loudness. */
static volatile int32_t g_tx_vol_q15 __attribute__((section(".dtcm"))) = 0x8000;

__attribute__((section(".itcm")))
static inline int32_t tx_scale(int32_t s) {
    return (int32_t)(((int64_t)s * (int64_t)g_tx_vol_q15) >> 15);
}

/* 1-pole DC blockers (~8 Hz @ 48 kHz) for hardware ADC L & R */
static float g_dc_xl1 = 0.0f, g_dc_yl1 = 0.0f;
static float g_dc_xr1 = 0.0f, g_dc_yr1 = 0.0f;

static void delay_us_600(uint32_t us) {
    uint32_t s = board_cycles();
    uint32_t c = us * 600u;
    while ((uint32_t)(board_cycles() - s) < c) __asm__ volatile("nop");
}

/* Set while QSPI backup/verify owns SD_B1_10/11 (shared with this I2C). */
static volatile uint8_t g_flash_op_lock = 0u;

/* Open-drain bit-banged I2C on confirmed LPI2C2 pins: SCL = GPIO_SD_B1_11, SDA = GPIO_SD_B1_10 */
static inline void scl_hi(void) { GPIO3_GDIR &= ~(1u << 11); }
static inline void scl_lo(void) { GPIO3_DR &= ~(1u << 11); GPIO3_GDIR |= (1u << 11); }
static inline void sda_hi(void) { GPIO3_GDIR &= ~(1u << 10); }
static inline void sda_lo(void) { GPIO3_DR &= ~(1u << 10); GPIO3_GDIR |= (1u << 10); }
static inline int  sda_rd(void) { return (GPIO3_PSR & (1u << 10)) ? 1 : 0; }
static inline void bbd(void)    { delay_us_600(5); } /* ~50 kHz rock-solid I2C */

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

static int i2c_write_reg(uint8_t addr7, uint8_t reg, uint8_t val) {
    if (g_flash_op_lock) return 0; /* SD_B1_10/11 owned by QSPI hold - do not bit-bang */
    sda_hi(); scl_hi(); bbd();
    sda_lo(); bbd();
    scl_lo(); bbd();
    int ok = i2c_write_byte((uint8_t)(addr7 << 1)) &&
             i2c_write_byte(reg) &&
             i2c_write_byte(val);
    sda_lo(); bbd(); scl_hi(); bbd(); sda_hi(); bbd();
    return ok;
}

/* Address-only probe: START, address + write, STOP. 1 = something acknowledged. */
static int i2c_probe(uint8_t addr7) {
    if (g_flash_op_lock) return 0;
    sda_hi(); scl_hi(); bbd();
    sda_lo(); bbd();
    scl_lo(); bbd();
    int ack = i2c_write_byte((uint8_t)(addr7 << 1));
    sda_lo(); bbd(); scl_hi(); bbd(); sda_hi(); bbd();
    return ack;
}

/* Set once this build's own codec answered (v1.3.74, codec_board_confirmed). */
static uint8_t g_board_confirmed = 0u;

static int i2c_read_reg(uint8_t addr7, uint8_t reg, uint8_t *val_out) {
    if (g_flash_op_lock) return 0;
    sda_hi(); scl_hi(); bbd();
    sda_lo(); bbd(); scl_lo(); bbd();
    if (!i2c_write_byte((uint8_t)(addr7 << 1)) || !i2c_write_byte(reg)) {
        sda_lo(); bbd(); scl_hi(); bbd(); sda_hi(); bbd();
        return 0;
    }
    /* Repeated START */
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
    /* NACK + STOP */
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
    tri -= 0x20000000; /* symmetric [-0x20000000, +0x1FFFFFFF] */
    return (tri >> 1) * 3;
}

/* Zero-wait ITCM SAI1 interrupt handler (~0.4 us @ 600 MHz)
 *
 * SAI1 TX FIFO word order (empirically verified):
 * With FSP=1 and FSE=1, the FIRST TDR0 write goes to the RIGHT channel and
 * the SECOND write goes to the LEFT channel.  This was confirmed by mode 4
 * (left-only tone): silence on 1st write, tone on 2nd write produced tone
 * on LEFT headphone only.
 *
 * ISR direct triangle scaling (modes 3-8):
 *   Old: (tri - 0x40000000) >> 1 → range -0x20000000 to -1 (~12.5% FS, all negative)
 *   New: (tri - 0x20000000) * 3  → range -0x60000000 to +0x5FFFFFFD (~75% FS, centered)
 *   Matches ring buffer mode 2 amplitude.  The old scaling produced buzzy-only
 *   output on all ISR-direct modes — likely too quiet for real DAC analog output,
 *   with the audible buzz being digital crosstalk from I2S data transitions on B1_01.
 *
 * Test tone modes:
 *   1 = soft 440 Hz on both channels (from codec_write_48)
 *   2 = loud 440 Hz on both channels (from codec_write_48)
 *   3 = ISR-generated 440 Hz triangle on both channels
 *   4 = left-only: 1st FIFO = silence (RIGHT), 2nd FIFO = tone (LEFT)
 *   5 = phase test A: 1st FIFO = tone, 2nd FIFO = -tone
 *   6 = phase test B: 1st FIFO = -tone, 2nd FIFO = tone
 *   7 = isolation A: 1st FIFO = tone (RIGHT), 2nd FIFO = silence (LEFT)
 *   8 = isolation B: 1st FIFO = silence (RIGHT), 2nd FIFO = tone (LEFT) */
__attribute__((section(".itcm")))
static void sai1_isr(void) {
    g_cstats.isr_count++;

    /* Clear any FIFO/sync error flags without clearing RE/BCE/FRIE */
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

    /* Drain available 4-word TDM128 frames from SAI1 RX FIFO (ADC1L, ADC2L, ADC1R, ADC2R) */
    for (int iter = 0; iter < 16; iter++) {
        uint32_t rfr = I2S1_RFR0;
        uint32_t words = ((rfr >> 16) - rfr) & 0x3Fu;
        if (words < 4u) break;
        int32_t l = (int32_t)I2S1_RDR0; /* Slot 0: ADC1L */
        (void)I2S1_RDR0;                /* Slot 1: ADC2L */
        int32_t r = (int32_t)I2S1_RDR0; /* Slot 2: ADC1R */
        (void)I2S1_RDR0;                /* Slot 3: ADC2R */
        int32_t al = (l < 0) ? -l : l;
        int32_t ar = (r < 0) ? -r : r;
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

    /* Refill SAI1 TX FIFO in 4-word TDM128 frames (empirically verified AK4619VN TDM128 order!):
     *   Slot 0 = DAC1L (+L), Slot 1 = DAC2L (+R), Slot 2 = DAC1R (-L), Slot 3 = DAC2R (-R)
     *   -> Left  balanced out = DAC1L - DAC1R = (+L) - (-L) = +2L
     *   -> Right balanced out = DAC2L - DAC2R = (+R) - (-R) = +2R */
    for (int iter = 0; iter < 8; iter++) {
        uint32_t tfr = I2S1_TFR0;
        uint32_t used = ((tfr >> 16) - tfr) & 0x3Fu;
        if (used > 20u) break;
        int32_t sl = 0, sr = 0;
        if (g_test_tone_mode >= 3u && g_test_tone_mode <= 8u) {
            int32_t tri = tx_scale(next_tri_440(&g_isr_phase));
            sl = tri; sr = tri;
            if (g_test_tone_mode == 4u || g_test_tone_mode == 8u) { sr = 0; }      /* Left only */
            else if (g_test_tone_mode == 7u)                      { sl = 0; }      /* Right only */
            else if (g_test_tone_mode == 5u)                      { sr = -tri; }   /* Inverted R */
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
        /* Empirically verified TDM128 true balanced stereo alignment on ToneX One (AK4619 0xAC + Reg 0x12=0x04):
         *   With SAI1 FSP=0, LRCK falls at SAI1 Slot 1 (AK4619VN Slot 0), so SAI1 Slot 0 carries AK4619VN
         *   Slot 3 of the PREVIOUS frame (N-1). Delaying Slot 0 by 1 sample aligns BOTH Right differential
         *   legs to the exact same sample N (fixing #53 Right-channel 1-sample comb roll-off):
         *     DAC2 (Slots 1,2) drives 1/4" LEFT  output: (+sl[N]) - (-sl[N]) = +2L
         *     DAC1 (Slots 3,0) drives 1/4" RIGHT output: (+sr[N]) - (-sr[N]) = +2R */
        I2S1_TDR0 = (uint32_t)(-g_tx_r_prev); /* Slot 0 -> AK Slot 3 of frame N-1: DAC1R (Right -) */
        I2S1_TDR0 = (uint32_t)( sl);          /* Slot 1 -> AK Slot 0 of frame N:   DAC2L (Left +)  */
        I2S1_TDR0 = (uint32_t)(-sl);          /* Slot 2 -> AK Slot 1 of frame N:   DAC2R (Left -)  */
        I2S1_TDR0 = (uint32_t)( sr);          /* Slot 3 -> AK Slot 2 of frame N:   DAC1L (Right +) */
        g_tx_r_prev = sr;
        g_cstats.tx_frames++;
    }
}

static __attribute__((noinline)) void codec_reset_rings(void) {
    __asm__ volatile("cpsid i" ::: "memory");
    memset(g_hw_tx_l, 0, sizeof(g_hw_tx_l));
    memset(g_hw_tx_r, 0, sizeof(g_hw_tx_r));
    g_hw_rx_rd = g_hw_rx_wr;
    g_hw_tx_wr = g_hw_tx_rd + HW_TX_TARGET_FRAMES;
    g_cstats.rx_overruns = 0;
    g_cstats.tx_underruns = 0;
    g_cstats.last_adc_l_pk = 0;
    g_cstats.last_adc_r_pk = 0;
    __asm__ volatile("cpsie i" ::: "memory");
}

static uint8_t g_last_dac_reg  = 0x18u; /* default 0.0 dB */
static uint8_t g_last_adc_reg  = 0x22u; /* default 0.0 dB (step 2) */
static uint8_t g_codec_unmuted = 0u;    /* 0 while muted during boot so HP boost ramps in */

static void codec_write_dac_vol(uint8_t reg_val) {
    (void)i2c_write_reg(0x10u, 0x0Eu, reg_val);
    (void)i2c_write_reg(0x10u, 0x0Fu, reg_val);
    (void)i2c_write_reg(0x10u, 0x10u, reg_val);
    (void)i2c_write_reg(0x10u, 0x11u, reg_val);
}

int codec_init(void) {
    memset(&g_cstats, 0, sizeof(g_cstats));
    g_hw_rx_wr = g_hw_rx_rd = 0;
    g_hw_tx_wr = g_hw_tx_rd = 0;
    g_tx_r_prev = 0;
    g_dc_xl1 = g_dc_yl1 = g_dc_xr1 = g_dc_yr1 = 0.0f;

    /* 1. Hold 1/4" Output Anti-Pop Mute ON (GPIO_AD_B0_03 = HIGH -> TP19 muted) and
     *    AK4619VN PDN LOW (GPIO_B1_04 = LOW), while enabling the analog split-rail power
     *    supply (GPIO_AD_B0_00 = HIGH -> TP23 = 3.30 V, ramps +/-V rails over ~150 ms). */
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

    /* 2. Lock Audio PLL4 to 786.432 MHz -> /64 = exact 12.288 MHz MCLK on GPIO_B0_13 */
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
    CCM_CS1CDR = (CCM_CS1CDR & ~0x1FFu) | (3u << 6) | 15u; /* pred=4, podf=16 -> 786.432/64 = 12.288 MHz */
    IOMUXC_GPR_GPR1 |= (1u << 19); /* SAI1_MCLK_DIR = output */
    IOMUXC_SW_MUX_CTL_PAD_GPIO_B0_13 = 3u;
    IOMUXC_SW_PAD_CTL_PAD_GPIO_B0_13 = (6u << 3) | (2u << 6);

    /* 3. Start SAI1 full-duplex 48 kHz clocks + IRQ_SAI1 FIRST (never stop BCLK/LRCK after RSTN=1!) */
    I2S1_TCSR = 0; I2S1_RCSR = 0;
    I2S1_TCSR = I2S_TCSR_SR | I2S_TCSR_FR;
    I2S1_RCSR = I2S_RCSR_SR | I2S_RCSR_FR;
    I2S1_TCSR = 0; I2S1_RCSR = 0;

    const uint32_t PAD_IO = (6u << 3) | (2u << 6);
    IOMUXC_SW_MUX_CTL_PAD_GPIO_B0_14 = 0x13u; IOMUXC_SW_PAD_CTL_PAD_GPIO_B0_14 = PAD_IO;
    IOMUXC_SW_MUX_CTL_PAD_GPIO_B0_15 = 0x13u; IOMUXC_SW_PAD_CTL_PAD_GPIO_B0_15 = PAD_IO;
    IOMUXC_SW_MUX_CTL_PAD_GPIO_B1_00 = 0x13u; IOMUXC_SW_PAD_CTL_PAD_GPIO_B1_00 = (1u << 16) | (1u << 12) | (1u << 13);
    IOMUXC_SW_MUX_CTL_PAD_GPIO_B1_01 = 0x03u; IOMUXC_SW_PAD_CTL_PAD_GPIO_B1_01 = PAD_IO;
    IOMUXC_SAI1_RX_BCLK_SELECT_INPUT  = 2u; /* GPIO_B0_14_ALT3 */
    IOMUXC_SAI1_RX_SYNC_SELECT_INPUT  = 2u; /* GPIO_B0_15_ALT3 */
    IOMUXC_SAI1_RX_DATA0_SELECT_INPUT = 2u; /* GPIO_B1_00_ALT3 */

    /* RX = Master: 12.288 MHz / 2 (DIV=0) = 6.144 MHz BCLK, 4x32-bit TDM128 = 48.000 kHz LRCK.
     * FSP=0 (active-HIGH LRCK rising edge on Slot 0) aligns SAI1 Slot 0..3 exactly to AK4619VN
     * TDM128 Slot 0..3 = (DAC1L, DAC1R, DAC2L, DAC2R) with zero 1-slot rotation! */
    I2S1_RCR1 = 7; /* FRF watermark at 8 words (2 TDM4 frames -> ~42 us ISR cadence) */
    I2S1_RCR2 = I2S_RCR2_SYNC(0) | I2S_RCR2_MSEL(1) | I2S_RCR2_BCP | I2S_RCR2_BCD | I2S_RCR2_DIV(0);
    I2S1_RCR3 = I2S_RCR3_RCE;
    I2S1_RCR4 = I2S_RCR4_FCONT | I2S_RCR4_FRSZ(3) | I2S_RCR4_SYWD(31) | I2S_RCR4_MF | I2S_RCR4_FSE | I2S_RCR4_FSD;
    I2S1_RCR5 = I2S_RCR5_WNW(31) | I2S_RCR5_W0W(31) | I2S_RCR5_FBT(31);
    I2S1_RMR  = 0;

    /* TX = Synchronous with RX (borrows RX clocks, 4x32-bit TDM128 on B1_01 -> DAC1L/1R/2L/2R) */
    I2S1_TCR1 = 16;
    I2S1_TCR2 = I2S_TCR2_SYNC(1) | I2S_TCR2_BCP;
    I2S1_TCR3 = I2S_TCR3_TCE;
    I2S1_TCR4 = I2S_TCR4_FCONT | I2S_TCR4_FRSZ(3) | I2S_TCR4_SYWD(31) | I2S_TCR4_MF | I2S_TCR4_FSE;
    I2S1_TCR5 = I2S_TCR5_WNW(31) | I2S_TCR5_W0W(31) | I2S_TCR5_FBT(31);
    I2S1_TMR  = 0;

    /* Install DTCM VTOR and start IRQ_SAI1 right now so SAI1 clocks & FIFOs stay 100% glitch-free forever! */
    __asm__ volatile("cpsid i" ::: "memory");
    memset(g_hw_tx_l, 0, sizeof(g_hw_tx_l));
    memset(g_hw_tx_r, 0, sizeof(g_hw_tx_r));
    g_hw_rx_wr = 0; g_hw_rx_rd = 0;
    g_hw_tx_rd = 0; g_hw_tx_wr = 0;

    board_irq_attach(IRQ_SAI1, sai1_isr, 0x20u); /* installs the DTCM vector table on first use */

    for (int i = 0; i < 16; i++) I2S1_TDR0 = 0u;
    I2S1_TCSR = I2S_TCSR_TE;
    I2S1_RCSR = I2S_RCSR_RE | I2S_RCSR_BCE | I2S_RCSR_FRIE;

    NVIC_ICPR1_REG = (1u << (IRQ_SAI1 - 32));
    NVIC_IPR_BASE[IRQ_SAI1] = 0x20u;
    NVIC_ISER1_REG = (1u << (IRQ_SAI1 - 32));
    __asm__ volatile("cpsie i" ::: "memory");
    board_delay_ms(15);

    /* Analog split-rail (AD_B0_00 HIGH) was already enabled in board_init_io() (>250 ms ago) */

    /* 4. Release AK4619VN PDN (GPIO_B1_04 HIGH) and let it stabilize */
    GPIO2_DR |= (1u << 20);
    GPIO2_GDIR |= (1u << 20);
    board_delay_ms(15);

    /* 4b. Configure AK4619VN over LPI2C2 (SCL = SD_B1_11, SDA = SD_B1_10) */
    const uint32_t PAD_I2C = (1u << 16) | (3u << 14) | (1u << 13) | (1u << 12) | (1u << 11) | (2u << 3);
    scl_hi(); sda_hi();
    IOMUXC_SW_MUX_CTL_PAD_GPIO_SD_B1_11 = 0x15u; IOMUXC_SW_PAD_CTL_PAD_GPIO_SD_B1_11 = PAD_I2C;
    IOMUXC_SW_MUX_CTL_PAD_GPIO_SD_B1_10 = 0x15u; IOMUXC_SW_PAD_CTL_PAD_GPIO_SD_B1_10 = PAD_I2C;
    delay_us_600(50);

    int ok = 1;
    ok &= i2c_write_reg(0x10, 0x00, 0x00); /* RSTN=0, standby during setup */
    ok &= i2c_write_reg(0x10, 0x01, 0xAC); /* TDM128 I2S compatible (TDM=1, DCF=010), 32-bit slot, BCKP=0 */
    ok &= i2c_write_reg(0x10, 0x02, 0x1C); /* SLOT=1 (slot-length basis for TDM128), 32-bit DAC, 24-bit ADC */
    ok &= i2c_write_reg(0x10, 0x03, 0x00); /* 256fs = 12.288 MHz @ 48 kHz */
    ok &= i2c_write_reg(0x10, 0x04, 0x22); /* ADC1 (Slot 2, high-headroom) 0 dB analog PGA (full +12.3 dBu headroom, unclipped!) */
    ok &= i2c_write_reg(0x10, 0x05, 0x22); /* ADC2 (Slot 0, high-gain +21.54 dB) 0 dB analog PGA (never clips early) */
    ok &= i2c_write_reg(0x10, 0x06, 0x30); /* ADC1L 0 dB digital vol */
    ok &= i2c_write_reg(0x10, 0x07, 0x30); /* ADC1R 0 dB digital vol */
    ok &= i2c_write_reg(0x10, 0x0A, 0x22); /* ADC1 & ADC2 Short-Delay Sharp Roll-off (-14 samples / -0.29 ms latency, no pre-ring) */
    ok &= i2c_write_reg(0x10, 0x0B, 0x00); /* Differential analog input */
    ok &= i2c_write_reg(0x10, 0x0D, 0x00); /* ADC unmuted, HPF enabled */
    /* Start DAC digital volume at -60 dB (0x90) while muted; codec_unmute() soft-ramps to target. */
    g_codec_unmuted = 0u;
    g_last_dac_reg  = 0x18u;
    ok &= i2c_write_reg(0x10, 0x0E, 0x90); /* DAC1L soft-muted (-60 dB) until codec_unmute() */
    ok &= i2c_write_reg(0x10, 0x0F, 0x90); /* DAC1R */
    ok &= i2c_write_reg(0x10, 0x10, 0x90); /* DAC2L */
    ok &= i2c_write_reg(0x10, 0x11, 0x90); /* DAC2R */
    ok &= i2c_write_reg(0x10, 0x12, 0x04); /* TDM128 stereo routing: DAC1=Slots 0/1, DAC2=Slots 2/3! */
    ok &= i2c_write_reg(0x10, 0x13, 0x05); /* De-emphasis OFF */
    ok &= i2c_write_reg(0x10, 0x14, 0x0A); /* DAC unmuted, short-delay sharp roll-off */
    ok &= i2c_write_reg(0x10, 0x00, 0x36); /* PMAD1/2 + PMDA1/2 ON, RSTN=0 */
    board_delay_ms(10);
    ok &= i2c_write_reg(0x10, 0x00, 0x37); /* Release RSTN=1 while SAI1 clocks run continuously! */
    g_cstats.i2c_ok = (uint32_t)ok;

    /* Board check (v1.3.74): the AK4619VN answers at 0x10 and nothing answers at the reserved 0x7F
     * (a stuck-low SDA would "answer" both). These are the pins and address this firmware has always
     * used at boot, so the check drives nothing new. ToneX One firmware RAM-booted onto another pedal
     * (the full-size TONEX Pedal) fails it, and main.c then never lets it write that pedal's flash. */
    if (i2c_probe(0x10) && !i2c_probe(0x7F)) g_board_confirmed = 1u;

    /* 5. Wait for DAC VCOM/DC settling while muted, then cleanly reset software ring indices & stats! */
    board_delay_ms(50);

    codec_reset_rings();

    /* Stay muted: the caller applies HP Boost / Input Trim, then codec_unmute(). */
    return ok;
}

int codec_board_confirmed(void) {
    return g_board_confirmed ? 1 : 0;
}

uint8_t codec_board_variant(void) {
    return 0u; /* the ToneX One comes in one version */
}

COLD_TEXT void codec_i2c_scan(uint32_t map[4]) {
    for (uint8_t a = 0x08u; a <= 0x77u; a++) {
        if (i2c_probe(a)) map[a >> 5] |= 1u << (a & 31u);
    }
}

void codec_unmute(void) {
    /* 1. Release analog output mute (GPIO_AD_B0_03 = LOW) while DAC sits at -60 dB digital silence */
    GPIO1_DR &= ~(1u << 3);
    board_delay_ms(8);
    /* 2. Soft-ramp AK4619VN DAC digital volume up to target (~32 ms total) for pop-free headphones */
    uint8_t target = g_last_dac_reg;
    uint8_t v = 0x78u; /* -48.0 dB */
    while (v > target) {
        codec_write_dac_vol(v);
        board_delay_ms(2);
        v = (v > (uint8_t)(target + 6u)) ? (uint8_t)(v - 6u) : target;
    }
    codec_write_dac_vol(target);
    /* Reset RX/TX ring indices after ~40 ms blocking soft-ramp so audio starts at exact target cushion. */
    codec_reset_rings();
    g_codec_unmuted = 1u;
}

uint32_t codec_rx_available(void) {
    return g_hw_rx_wr - g_hw_rx_rd;
}

void codec_read_48(float out_l[DSP_BLOCK_SIZE], float out_r[DSP_BLOCK_SIZE]) {
    static const float SCALE = 1.0f / 2147483648.0f; /* 32-bit MSB-aligned 24-bit sample -> [-1, +1) */
    /* Keep latency tightly bounded if main loop ever fell behind */
    uint32_t avail = g_hw_rx_wr - g_hw_rx_rd;
    uint32_t tx_used = g_hw_tx_wr - g_hw_tx_rd;
    if (codec_rx_should_trim(avail, tx_used, (uint32_t)DSP_BLOCK_SIZE, HW_TX_TARGET_FRAMES)) {
        g_hw_rx_rd = g_hw_rx_wr - (uint32_t)DSP_BLOCK_SIZE;
    }

    float xl1 = g_dc_xl1, yl1 = g_dc_yl1;
    float xr1 = g_dc_xr1, yr1 = g_dc_yr1;
    for (int i = 0; i < DSP_BLOCK_SIZE; i++) {
        uint32_t rd = g_hw_rx_rd;
        float fl = 0.0f, fr = 0.0f;
        if (g_hw_rx_wr != rd) {
            uint32_t idx = rd & HW_RING_MASK;
            fl = (float)g_hw_rx_l[idx] * SCALE;
            fr = (float)g_hw_rx_r[idx] * SCALE;
            g_hw_rx_rd = rd + 1u;
        }
        /* Gentle 1-pole DC blocker (~15 Hz @ 48 kHz) */
        float yl = fl - xl1 + 0.998f * yl1;
        xl1 = fl; yl1 = yl;
        float yr = fr - xr1 + 0.998f * yr1;
        xr1 = fr; yr1 = yr;
        out_l[i] = yl;
        out_r[i] = yr;
    }
    g_dc_xl1 = xl1; g_dc_yl1 = yl1;
    g_dc_xr1 = xr1; g_dc_yr1 = yr1;
}

static inline int32_t float_to_i32_dac(float x) {
    if (x > 0.999f)  x = 0.999f;
    if (x < -0.999f) x = -0.999f;
    return (int32_t)(x * 2147000000.0f);
}

void codec_write_48(const float in_l[DSP_BLOCK_SIZE], const float in_r[DSP_BLOCK_SIZE]) {
    /* Lock-free SPSC: ONLY codec_write_48 writes g_hw_tx_wr; ONLY sai1_isr writes g_hw_tx_rd! */
    uint32_t rd = g_hw_tx_rd;
    uint32_t wr = g_hw_tx_wr;
    uint32_t used = wr - rd;
    uint32_t rx_avail = g_hw_rx_wr - g_hw_rx_rd;

    uint32_t excess = codec_rx_underrun_excess(rx_avail, used, (uint32_t)DSP_BLOCK_SIZE, HW_TX_TARGET_FRAMES);
    if (excess > 0u) {
        g_hw_rx_rd += excess;
        rx_avail = g_hw_rx_wr - g_hw_rx_rd;
    }

    uint32_t pad = codec_tx_reprime_frames(rx_avail, used, (uint32_t)DSP_BLOCK_SIZE, HW_TX_TARGET_FRAMES);
    if (pad > 0u) {
        for (uint32_t k = 0u; k < pad; k++) {
            uint32_t idx = wr & HW_RING_MASK;
            g_hw_tx_l[idx] = 0;
            g_hw_tx_r[idx] = 0;
            wr++;
        }
        __asm__ volatile("dmb" ::: "memory");
        g_hw_tx_wr = wr;
        used = wr - g_hw_tx_rd;
    }

    if (used + (uint32_t)DSP_BLOCK_SIZE >= HW_RING_FRAMES) return; /* ring full: never overwrite unread frames */

    for (int i = 0; i < DSP_BLOCK_SIZE; i++) {
        uint32_t idx = wr & HW_RING_MASK;
        /* True independent stereo: sai1_isr packs (+L, -L, +R, -R) into 4-slot TDM128
         * so Left = DAC1L - DAC1R = +2L and Right = DAC2L - DAC2R = +2R! */
        if (g_test_tone_mode == 1u || g_test_tone_mode == 2u) {
            int32_t tri = next_tri_440(&g_wr_phase);
            if (g_test_tone_mode == 1u) tri >>= 2; /* ~0.18 FS */
            tri = tx_scale(tri);
            g_hw_tx_l[idx] = tri;
            g_hw_tx_r[idx] = tri;
        } else {
            g_hw_tx_l[idx] = float_to_i32_dac(in_l[i]);
            g_hw_tx_r[idx] = float_to_i32_dac(in_r[i]);
        }
        wr++;
    }
    /* Publish TX and clamp RX+TX atomically so an underrun during sample conversion cannot leave drift. */
    __asm__ volatile("cpsid i" ::: "memory");
    g_hw_tx_wr = wr;
    uint32_t rx_a = g_hw_rx_wr - g_hw_rx_rd;
    uint32_t tx_u = g_hw_tx_wr - g_hw_tx_rd;
    if (rx_a + tx_u > HW_TX_TARGET_FRAMES) {
        uint32_t drop = (rx_a + tx_u) - HW_TX_TARGET_FRAMES;
        if (drop > rx_a) drop = rx_a;
        g_hw_rx_rd += drop;
    }
    __asm__ volatile("cpsie i" ::: "memory");
}

uint32_t codec_tx_buffered(void) {
    return g_hw_tx_wr - g_hw_tx_rd;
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
    uint8_t reg_val = (uint8_t)(0x18u - steps); /* 0x18 = 0.0 dB .. 0x00 = +12.0 dB (0.5 dB/step) */
    if (reg_val == g_last_dac_reg) return;
    g_last_dac_reg = reg_val;
    if (g_codec_unmuted) {
        codec_write_dac_vol(reg_val);
    }
}

void codec_set_adc_gain_step(uint8_t step) {
    /* Dual-ADC HDR mode locks both AK4619VN analog PGAs at 0 dB:
     *   ADC1 (Reg 0x04, Slot 2) = 0 dB (0x22): full ~+12.3 dBu unclipped analog headroom.
     *   ADC2 (Reg 0x05, Slot 0) = 0 dB (0x22): +21.545 dB external low-noise preamp (quiet passages).
     * Input Trim is applied in float relative to 0 dB (HDR_ADC_REF_DB = 0.0 dB). */
    (void)step;
    if (g_last_adc_reg == 0x22u) return;
    g_last_adc_reg = 0x22u;
    (void)i2c_write_reg(0x10u, 0x04u, 0x22u);
    (void)i2c_write_reg(0x10u, 0x05u, 0x22u);
}

int codec_i2c_write(uint8_t reg, uint8_t val) {
    return i2c_write_reg(0x10u, reg, val);
}

COLD_TEXT int codec_i2c_read(uint8_t reg, uint8_t *val_out) {
    return i2c_read_reg(0x10u, reg, val_out);
}

void codec_reset_adc_peaks(void) {
    g_cstats.last_adc_l_pk = 0;
    g_cstats.last_adc_r_pk = 0;
}

void codec_pause_for_flash(void) {
    g_flash_op_lock = 1u;
    __asm__ volatile("cpsid i" ::: "memory");
    NVIC_ICER1_REG = (1u << (IRQ_SAI1 - 32));
    __asm__ volatile("cpsie i" ::: "memory");
}

void codec_resume_after_flash(void) {
    __asm__ volatile("cpsid i" ::: "memory");
    NVIC_ISER1_REG = (1u << (IRQ_SAI1 - 32));
    __asm__ volatile("cpsie i" ::: "memory");
    g_flash_op_lock = 0u;
}

void codec_shutdown(void) {
    /* Soft-mute DAC digital volume before engaging analog mute (AD_B0_03 HIGH) */
    g_codec_unmuted = 0u;
    codec_write_dac_vol(0xFFu);
    board_delay_ms(4);
    /* Engage anti-pop output mute (AD_B0_03 HIGH) before stopping SAI1 / AK4619VN */
    GPIO1_DR |= (1u << 3);
    board_delay_ms(10);
    __asm__ volatile("cpsid i" ::: "memory");
    NVIC_ICER1_REG = (1u << (IRQ_SAI1 - 32));
    I2S1_TCSR = 0;
    I2S1_RCSR = 0;
    /* Power down AK4619VN PDN (B1_04 LOW) and analog split-rail (AD_B0_00 LOW) */
    GPIO2_DR &= ~(1u << 20);
    GPIO1_DR &= ~(1u << 0);
    /* Restore SD_B1_10/11 back to FlexSPI ALT1 */
    scl_hi(); sda_hi();
    IOMUXC_SW_MUX_CTL_PAD_GPIO_SD_B1_11 = 1u;
    IOMUXC_SW_MUX_CTL_PAD_GPIO_SD_B1_10 = 1u;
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
