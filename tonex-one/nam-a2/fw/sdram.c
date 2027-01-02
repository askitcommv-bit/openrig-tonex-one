/* SEMC SDRAM bring-up for ToneX One.
 *
 * Replays the stock boot DCD's SEMC + EMC-pin programming (flash dump 0x1030),
 * but:
 *   - does not rewrite CCM_CCGRx / AHB dividers (OpenRig already owns those)
 *   - sets only PLL2 PFD2 + SEMC_CLK bits needed for ~164 MHz SEMC
 *   - forces BR0 to a 16 MB window (MS=12) so a stray access past the chip
 *     faults instead of silently aliasing the mirror
 *
 * The default map marks 0x80000000 execute-never. After SEMC bring-up, the MPU
 * configures four regions before enabling L1 D-cache:
 *   0: 0x80000000  16/32 MB SDRAM data pool (WBWA cacheable, XN; 32 MB on ik129)
 *   1: 0x80000000 256 KB  .text.cold window (WBWA cacheable, executable; overrides region 0)
 *   2: 0x20242000  24 KB  USBDMA via 32 KB base 0x20240000 + SRD=0x03 (non-cacheable, XN)
 *   3: 0x60000000  16 MB  FlexSPI QSPI flash AHB window (non-cacheable, XN)
 * USB Host EHCI descriptors/buffers live in DTCM (hardware D-cache bypass). */

#include "sdram.h"
#include "cold.h"
#include "board.h"
#include "../deps/imxrt.h"

#if defined(TONEX_PEDAL_IK129) || defined(TONEX_ONE_PLUS)
#define SDRAM_BR0_VAL    0x8000001Bu /* base | MS=13 (32 MB) | VLD */
#else
#define SDRAM_BR0_VAL    0x80000019u /* base | MS=12 (16 MB) | VLD */
#endif
#define SEMC_IPCMD_KEY   0xA55A0000u
#define SEMC_IP_PRECHARGE_ALL  (SEMC_IPCMD_KEY | 0x0Fu)
#define SEMC_IP_AUTOREFRESH    (SEMC_IPCMD_KEY | 0x0Cu)
#define SEMC_IP_MODESET        (SEMC_IPCMD_KEY | 0x0Au)

#define PFD2_FRAC_SHIFT  16
#define PFD2_CLKGATE     (1u << 23)
#define PFD2_FRAC_MASK   (0x3Fu << PFD2_FRAC_SHIFT)

static int g_ok;
static int g_is_32mb;
static int g_cold;
int g_ext_itcm;
static uint8_t *g_bump;
static uint8_t *g_bump_end;
#ifdef TONEX_ONE_PLUS_BLE_CENTRAL
_Static_assert(CYBT_HCD_FLASH_OFFSET >= COLD_FLASH_OFFSET + COLD_FLASH_MAX,
               "CYBT HCD flash slot overlaps cold blob");
_Static_assert(CYBT_HCD_FLASH_OFFSET + CYBT_HCD_STAGING_MAX <= 0x00100000u,
               "CYBT HCD flash slot overlaps persisted storage");
static const uint8_t *g_cybt_hcd;
static uint32_t g_cybt_hcd_len;
static uint32_t g_cybt_hcd_crc;
#endif

static void sdram_pins(void) {
    /* GPIO_EMC_00..39 (00..40 on ik129 32 MB) → SEMC (ALT0). Pad = 0x110F9 matches the stock DCD.
     * EMC_39 (DQS) keeps SION (mux 0x10) as in the DCD. */
    volatile uint32_t *mux = &IOMUXC_SW_MUX_CTL_PAD_GPIO_EMC_00;
    volatile uint32_t *pad = &IOMUXC_SW_PAD_CTL_PAD_GPIO_EMC_00;
#if defined(TONEX_PEDAL_IK129) || defined(TONEX_ONE_PLUS)
    const int n_pins = 41;
#else
    const int n_pins = 40;
#endif
    for (int i = 0; i < n_pins; i++) {
        mux[i] = (i == 39) ? 0x10u : 0x0u;
        pad[i] = 0x000110F9u;
    }
}

static void sdram_clock(void) {
    /* SYS PLL (PLL2) on — ROM / prior boot usually left it running. */
    if ((CCM_ANALOG_PLL_SYS & CCM_ANALOG_PLL_SYS_POWERDOWN) ||
        !(CCM_ANALOG_PLL_SYS & CCM_ANALOG_PLL_SYS_ENABLE)) {
        CCM_ANALOG_PLL_SYS = CCM_ANALOG_PLL_SYS_ENABLE | CCM_ANALOG_PLL_SYS_DIV_SELECT;
        while (!(CCM_ANALOG_PLL_SYS & CCM_ANALOG_PLL_SYS_LOCK)) {}
    }

    /* PFD2 frac = 29 → 528 * 18 / 29 ≈ 328 MHz; SEMC_PODF=1 → ~164 MHz. */
    uint32_t pfd = CCM_ANALOG_PFD_528;
    pfd |= PFD2_CLKGATE;
    CCM_ANALOG_PFD_528 = pfd;
    pfd = (CCM_ANALOG_PFD_528 & ~PFD2_FRAC_MASK) | (29u << PFD2_FRAC_SHIFT);
    pfd &= ~PFD2_CLKGATE;
    CCM_ANALOG_PFD_528 = pfd;

    /* SEMC clock = PLL2 PFD2 / (PODF+1). Do not touch AHB/IPG fields. */
    while (CCM_CDHIPR & CCM_CDHIPR_SEMC_PODF_BUSY) {}
    uint32_t cbcdr = CCM_CBCDR;
    cbcdr &= ~(CCM_CBCDR_SEMC_PODF(7) | CCM_CBCDR_SEMC_ALT_CLK_SEL);
    cbcdr |= CCM_CBCDR_SEMC_CLK_SEL | CCM_CBCDR_SEMC_PODF(1);
    CCM_CBCDR = cbcdr;
    while (CCM_CDHIPR & CCM_CDHIPR_SEMC_PODF_BUSY) {}

    /* SEMC gate already on via board_init_clocks (CCGR3 = all-ones); reinforce. */
    CCM_CCGR3 |= CCM_CCGR3_SEMC(CCM_CCGR_ON);
}

static int ipcmd_wait(uint32_t timeout_cycles) {
    uint32_t t0 = board_cycles();
    while (!(SEMC_INTR & SEMC_INTR_IPCMDDONE)) {
        if ((board_cycles() - t0) > timeout_cycles) return 0;
    }
    SEMC_INTR = SEMC_INTR_IPCMDDONE; /* W1C */
    return 1;
}

static int ipcmd(uint32_t cmd) {
    while (!(SEMC_STS0 & SEMC_STS0_IDLE)) {}
    SEMC_IPCR0 = SDRAM_BASE;
    SEMC_IPCMD = cmd;
    /* ~1 ms at 600 MHz is plenty for precharge / refresh / modeset */
    return ipcmd_wait(600000u);
}

static void sdram_semc_program(void) {
    /* Values from the stock ToneX One DCD SEMC block (probe-verified). */
    SEMC_MCR     = 0x10000004u;
    SEMC_BMCR0   = 0x00030524u;
    SEMC_BMCR1   = 0x06030524u;
    SEMC_BR0     = SDRAM_BR0_VAL;
    /* Other CS windows: clear VLD so we do not claim empty address space. */
    SEMC_BR1 = 0; SEMC_BR2 = 0; SEMC_BR3 = 0;
    SEMC_BR4 = 0; SEMC_BR5 = 0; SEMC_BR6 = 0; SEMC_BR7 = 0; SEMC_BR8 = 0;
    SEMC_IOCR    = 0x000079A8u;
    SEMC_SDRAMCR0 = 0x00000F31u;
    SEMC_SDRAMCR1 = 0x00652922u;
    SEMC_SDRAMCR2 = 0x00010920u;
    SEMC_SDRAMCR3 = 0x50210A08u; /* RENEN off until after IP init */
    SEMC_DBICR0  = 0x00000021u;
    SEMC_DBICR1  = 0x00888888u;
    SEMC_IPCR1   = 0x00000002u;
    SEMC_IPCR2   = 0x00000000u;
}

static int sdram_ip_init(void) {
    if (!ipcmd(SEMC_IP_PRECHARGE_ALL)) return 0;
    if (!ipcmd(SEMC_IP_AUTOREFRESH)) return 0;
    if (!ipcmd(SEMC_IP_AUTOREFRESH)) return 0;
    while (!(SEMC_STS0 & SEMC_STS0_IDLE)) {}
    SEMC_IPTXDAT = 0x00000033u; /* burst length / CAS as in stock DCD */
    if (!ipcmd(SEMC_IP_MODESET)) return 0;
    SEMC_SDRAMCR3 = 0x50210A09u; /* enable refresh */
    return 1;
}

/* Region 0: External SDRAM data pool (16 MB SIZE=23, or 32 MB SIZE=24 on ik129) — Normal WBWA cacheable, XN.
 * Region 1: First 256 KB cold-code window (SIZE=17, higher priority overrides Region 0) -
 *           Normal WBWA cacheable, executable.
 * Region 2: 0x20240000 32 KB with SRD=0x03 (disables 0x20240000..0x20241FFF) ->
 *           covers exact 24 KB USBDMA (0x20242000..0x20247FFF) as Normal non-cacheable.
 * Region 3: 0x60000000 16 MB FlexSPI QSPI flash AHB window — Normal non-cacheable. */
#if defined(TONEX_PEDAL_IK129) || defined(TONEX_ONE_PLUS)
#define SDRAM_DATA_SIZE SCB_MPU_RASR_SIZE(24)
#else
#define SDRAM_DATA_SIZE SCB_MPU_RASR_SIZE(23)
#endif
#define SDRAM_DATA_RASR (SCB_MPU_RASR_XN | SCB_MPU_RASR_AP(3) | SCB_MPU_RASR_TEX(1) | \
                         SCB_MPU_RASR_C | SCB_MPU_RASR_B | SDRAM_DATA_SIZE | \
                         SCB_MPU_RASR_ENABLE)
#define COLD_RASR       (SCB_MPU_RASR_AP(3) | SCB_MPU_RASR_TEX(1) | SCB_MPU_RASR_C | \
                         SCB_MPU_RASR_B | SCB_MPU_RASR_SIZE(17) | SCB_MPU_RASR_ENABLE)
#define USBDMA_RASR     (SCB_MPU_RASR_XN | SCB_MPU_RASR_AP(3) | SCB_MPU_RASR_TEX(1) | \
                         SCB_MPU_RASR_SRD(0x03u) | SCB_MPU_RASR_SIZE(14) | SCB_MPU_RASR_ENABLE)
#define QSPI_AHB_RASR   (SCB_MPU_RASR_XN | SCB_MPU_RASR_AP(3) | SCB_MPU_RASR_TEX(1) | \
                         SCB_MPU_RASR_SIZE(23) | SCB_MPU_RASR_ENABLE)

__attribute__((noinline))
static void dcache_op_all(volatile uint32_t *reg) {
    SCB_ID_CSSELR = 0u;
    __asm__ volatile("dsb" ::: "memory");
    uint32_t ccsidr = SCB_ID_CCSIDR;
    uint32_t sets = ((ccsidr >> 13) & 0x7FFFu) + 1u;
    uint32_t ways = ((ccsidr >> 3)  & 0x3FFu)  + 1u;
    uint32_t line_shift = (ccsidr & 7u) + 4u;
    uint32_t way_shift  = (ways > 1u) ? (uint32_t)__builtin_clz(ways - 1u) : 31u;
    for (uint32_t s = 0u; s < sets; s++) {
        for (uint32_t w = 0u; w < ways; w++) {
            *reg = (w << way_shift) | (s << line_shift);
        }
    }
    __asm__ volatile("dsb" ::: "memory");
}

static void dcache_enable(void) {
    if (SCB_CCR & SCB_CCR_DC) return;
    dcache_op_all(&SCB_CACHE_DCISW);
    SCB_CCR |= SCB_CCR_DC;
    __asm__ volatile("dsb\nisb" ::: "memory");
}

void sdram_dcache_disable(void) {
    if (SCB_CCR & SCB_CCR_DC) {
        SCB_CCR &= ~SCB_CCR_DC;
        __asm__ volatile("dsb\nisb" ::: "memory");
        dcache_op_all(&SCB_CACHE_DCCISW);
        __asm__ volatile("isb" ::: "memory");
    }
    SCB_MPU_CTRL = 0u;
    __asm__ volatile("dsb\nisb" ::: "memory");
}

static void cold_arm_mpu(void) {
    __asm__ volatile("dmb" ::: "memory");
    SCB_MPU_CTRL = 0;
    __asm__ volatile("dsb\nisb" ::: "memory");

    SCB_MPU_RBAR = (SDRAM_BASE & SCB_MPU_RBAR_ADDR_MASK) | SCB_MPU_RBAR_VALID | SCB_MPU_RBAR_REGION(0);
    SCB_MPU_RASR = SDRAM_DATA_RASR;

    SCB_MPU_RBAR = (SDRAM_BASE & SCB_MPU_RBAR_ADDR_MASK) | SCB_MPU_RBAR_VALID | SCB_MPU_RBAR_REGION(1);
    SCB_MPU_RASR = COLD_RASR;

    SCB_MPU_RBAR = (0x20240000u & SCB_MPU_RBAR_ADDR_MASK) | SCB_MPU_RBAR_VALID | SCB_MPU_RBAR_REGION(2);
    SCB_MPU_RASR = USBDMA_RASR;

    SCB_MPU_RBAR = (0x60000000u & SCB_MPU_RBAR_ADDR_MASK) | SCB_MPU_RBAR_VALID | SCB_MPU_RBAR_REGION(3);
    SCB_MPU_RASR = QSPI_AHB_RASR;

    for (uint32_t r = 4u; r < 16u; r++) {
        SCB_MPU_RNR  = r;
        SCB_MPU_RASR = 0u;
    }

    __asm__ volatile("dsb\nisb" ::: "memory");
    SCB_MPU_CTRL = SCB_MPU_CTRL_PRIVDEFENA | SCB_MPU_CTRL_ENABLE;
    __asm__ volatile("dsb\nisb" ::: "memory");
    SCB_CACHE_ICIALLU = 0;
    SCB_CACHE_BPIALL = 0;
    __asm__ volatile("dsb\nisb" ::: "memory");
}

/* Own function so the index cannot be a leftover register from the SEMC setup.
 * The inlined loop in sdram_init() used r5 without clearing it. */
__attribute__((noinline))
static void cold_copy_words(volatile uint32_t *dst, const volatile uint32_t *src, uint32_t words) {
    for (uint32_t i = 0; i < words; i++) dst[i] = src[i];
}

/* Copies the ITCM part of the cold blob (.ext_itcm, right after the SDRAM part in the same
 * source) into ITCM and checks it. Runs from SDRAM itself, once the cold copy is in place, so it
 * costs no space in the full boot image. src_words bounds the source (staging area or flash slot). */
COLD_TEXT static int ext_itcm_load(const volatile uint32_t *src, uint32_t src_words) {
    uint32_t words = (uint32_t)(&__ext_itcm_end - &__ext_itcm_start);
    uint32_t off   = (uint32_t)(&__ext_itcm_lma - &__cold_lma);
    if (words == 0u || off + words > src_words) return 0;
    const volatile uint32_t *from = src + off;
    if (from[0] != EXT_ITCM_MAGIC) return 0; /* a cold blob from a build without it */
    volatile uint32_t *dst = &__ext_itcm_start;
    for (uint32_t i = 0; i < words; i++) dst[i] = from[i];
    __asm__ volatile("dsb\nisb" ::: "memory");
    for (uint32_t i = 0; i < words; i++) {
        if (dst[i] != from[i]) return 0;
    }
    return 1;
}

static int take_preload_flag(void) {
    volatile uint32_t *flag = (volatile uint32_t *)COLD_PRELOAD_FLAG_ADDR;
    if (*flag != COLD_MAGIC) return 0;
    *flag = 0u;
    return 1;
}

/* Hardens FlexSPI1 AHB reads (matching qspi_ro_read_ahb) before cold-boot AHB copies so
 * Winbond W25Q128JV-IM (EF7018) never hits ROM default AHB prefetch/cache glitches. */
static void sdram_harden_flexspi_ahb(void) {
    for (uint32_t t = 0; t < 100000u; t++) {
        uint32_t s = FLEXSPI_STS0;
        if ((s & FLEXSPI_STS0_ARBIDLE) && (s & FLEXSPI_STS0_SEQIDLE)) break;
    }
    FLEXSPI_MCR2 |= FLEXSPI_MCR2_CLRAHBBUFOPT;
    FLEXSPI_AHBCR &= ~(FLEXSPI_AHBCR_PREFETCHEN | FLEXSPI_AHBCR_CACHABLEEN | FLEXSPI_AHBCR_BUFFERABLEEN);
    FLEXSPI_AHBRXBUF0CR0 = (FLEXSPI_AHBRXBUF0CR0 & ~(FLEXSPI_AHBRXBUFCR0_PREFETCHEN | FLEXSPI_AHBRXBUFCR0_BUFSZ_MASK))
                           | FLEXSPI_AHBRXBUFCR0_BUFSZ(0xFFu);
    FLEXSPI_AHBRXBUF1CR0 &= ~FLEXSPI_AHBRXBUFCR0_PREFETCHEN;
    FLEXSPI_AHBRXBUF2CR0 &= ~FLEXSPI_AHBRXBUFCR0_PREFETCHEN;
    FLEXSPI_AHBRXBUF3CR0 &= ~FLEXSPI_AHBRXBUFCR0_PREFETCHEN;
    __asm__ volatile("dsb\nisb" ::: "memory");
}

static int sdram_selftest(void) {
    volatile uint32_t *base = (volatile uint32_t *)SDRAM_BASE;
    /* Stay above the cold window (SDRAM_COLD_RESERVE). The stub is copied in after this test.
     * 32 MB builds include the explicit 16 MB alias pair (0x100000 vs 0x1100000) so a 32 MB build
     * accidentally RAM-booted onto 16 MB hardware fails selftest deterministically. */
    static const uint32_t offs[] = {
#if defined(TONEX_PEDAL_IK129) || defined(TONEX_ONE_PLUS)
        0x100000u, 0x200000u, 0x400000u, 0x800000u, 0x1000000u, 0x1100000u, 0x1FFFFFCu
#else
        0x100000u, 0x200000u, 0x400000u, 0x800000u, 0xFFFFFCu
#endif
    };
    for (unsigned i = 0; i < sizeof(offs) / sizeof(offs[0]); i++) {
        uint32_t o = offs[i] / 4u;
        uint32_t pat = 0xA5A50000u ^ (uint32_t)(o * 2654435761u);
        base[o] = pat;
    }
    __asm__ volatile("dsb" ::: "memory");
    for (unsigned i = 0; i < sizeof(offs) / sizeof(offs[0]); i++) {
        uint32_t o = offs[i] / 4u;
        uint32_t pat = 0xA5A50000u ^ (uint32_t)(o * 2654435761u);
        if (base[o] != pat) return 0;
        base[o] = ~pat;
    }
    __asm__ volatile("dsb" ::: "memory");
    for (unsigned i = 0; i < sizeof(offs) / sizeof(offs[0]); i++) {
        uint32_t o = offs[i] / 4u;
        uint32_t pat = 0xA5A50000u ^ (uint32_t)(o * 2654435761u);
        if (base[o] != ~pat) return 0;
    }
    return 1;
}

#ifdef TONEX_ONE_PLUS_BLE_CENTRAL
COLD_TEXT static void sdram_load_cybt_hcd_cold(int from_preload) {
    g_cybt_hcd = 0;
    g_cybt_hcd_len = 0u;
    g_cybt_hcd_crc = 0u;
    volatile uint32_t *hdr = (volatile uint32_t *)CYBT_HCD_STAGING_ADDR;
    const volatile uint32_t *src_hdr = 0;
    if (from_preload) {
        if (hdr[0] == CYBT_HCD_MAGIC) src_hdr = hdr;
    } else if (*(const volatile uint32_t *)COLD_FLASH_BOOT_FLAG == COLD_FLASH_BOOT_MAGIC) {
        const volatile uint32_t *ahb = (const volatile uint32_t *)CYBT_HCD_FLASH_AHB_ADDR;
        if (ahb[0] == CYBT_HCD_MAGIC) src_hdr = ahb;
    }
    if (src_hdr) {
        uint32_t len = src_hdr[1];
        uint32_t crc = src_hdr[2];
        hdr[0] = 0u;
        if (len > 0u && len <= (CYBT_HCD_STAGING_MAX - 16u)) {
            uint32_t words = (len + 3u) / 4u;
            uintptr_t p = ((uintptr_t)g_bump + 31u) & ~(uintptr_t)31u;
            uint32_t alloc_bytes = words * 4u;
            if (p + alloc_bytes >= p && (uint8_t *)(p + alloc_bytes) <= g_bump_end) {
                g_bump = (uint8_t *)(p + alloc_bytes);
                volatile uint32_t *dst32 = (volatile uint32_t *)p;
                const volatile uint32_t *src32 = src_hdr + 4u;
                for (uint32_t i = 0u; i < words; i++) dst32[i] = src32[i];
                __asm__ volatile("dsb" ::: "memory");
                g_cybt_hcd = (const uint8_t *)p;
                g_cybt_hcd_len = len;
                g_cybt_hcd_crc = crc;
            }
        }
    } else {
        hdr[0] = 0u;
    }
}

COLD_TEXT const uint8_t *sdram_cybt_hcd(uint32_t *len_out, uint32_t *crc_out) {
    if (len_out) *len_out = g_cybt_hcd_len;
    if (crc_out) *crc_out = g_cybt_hcd_crc;
    return g_cybt_hcd;
}
#endif

int sdram_init(void) {
    g_ok = 0;
    g_is_32mb = 0;
    g_cold = 0;
    g_ext_itcm = 0;
    g_bump = 0;
    g_bump_end = 0;

    /* Firmware owns SEMC. sdram_clock() changes only PFD2 and the SEMC bits of
     * CBCDR, so the USB PLL and the AHB divider stay as a normal RAM boot left them. */
    sdram_clock();
    sdram_pins();
    board_delay_ms(1); /* >200 µs after clock before IP commands */

    sdram_semc_program();
    if (!sdram_ip_init()) return 0;
    if (!sdram_selftest()) return 0;
#if defined(TONEX_PEDAL_IK129) || defined(TONEX_ONE_PLUS)
    g_is_32mb = 1;
#else
    {
        /* Probe 16 MB vs 32 MB physical SDRAM non-aliasing before locking BR0 at 16 MB so a
         * ToneX One image RAM-booted onto 32 MB TONEX ONE+ / TONEX Pedal refuses FlexSPI/writes. */
        uint32_t saved_mux40 = IOMUXC_SW_MUX_CTL_PAD_GPIO_EMC_40;
        uint32_t saved_pad40 = IOMUXC_SW_PAD_CTL_PAD_GPIO_EMC_40;
        IOMUXC_SW_MUX_CTL_PAD_GPIO_EMC_40 = 0x0u;
        IOMUXC_SW_PAD_CTL_PAD_GPIO_EMC_40 = 0x000110F9u;
        SEMC_BR0 = 0x8000001Bu;
        __asm__ volatile("dsb\nisb" ::: "memory");
        volatile uint32_t *lo = (volatile uint32_t *)(SDRAM_BASE + 0x100000u);
        volatile uint32_t *hi = (volatile uint32_t *)(SDRAM_BASE + 0x1100000u);
        *lo = 0x13579BDFu;
        __asm__ volatile("dsb" ::: "memory");
        *hi = 0x2468ACE0u;
        __asm__ volatile("dsb" ::: "memory");
        g_is_32mb = (*lo == 0x13579BDFu && *hi == 0x2468ACE0u) ? 1 : 0;
        SEMC_BR0 = SDRAM_BR0_VAL;
        IOMUXC_SW_MUX_CTL_PAD_GPIO_EMC_40 = saved_mux40;
        IOMUXC_SW_PAD_CTL_PAD_GPIO_EMC_40 = saved_pad40;
        __asm__ volatile("dsb\nisb" ::: "memory");
    }
#endif

    int from_preload = take_preload_flag();
    {
        const volatile uint32_t *src = 0;
        uint32_t max_words = SDRAM_COLD_RESERVE / 4u;
        uint32_t src_words = COLD_FLASH_MAX / 4u; /* the whole blob, ITCM part included */
        if (from_preload) {
            /* RAM boot (Step 1 SDP): host parked .cold.bin in OCRAM staging (0x20242000..0x2027C01F,
             * safely reclaiming NOLOAD .usbdma before codec_init()/usb_role_init() run). */
            src = (const volatile uint32_t *)COLD_STAGING_ADDR;
            if ((COLD_STAGING_MAX / 4u) < max_words) max_words = COLD_STAGING_MAX / 4u;
            src_words = COLD_STAGING_MAX / 4u;
        } else if (*(const volatile uint32_t *)COLD_FLASH_BOOT_FLAG == COLD_FLASH_BOOT_MAGIC) {
            /* Cold QSPI boot (Step 3 installed): harden FlexSPI1 AHB then read .cold.bin via AHB. */
            sdram_harden_flexspi_ahb();
            const volatile uint32_t *ahb = (const volatile uint32_t *)COLD_FLASH_AHB_ADDR;
            if (ahb[0] == COLD_MAGIC) src = ahb;
        }
        if (src) {
            volatile uint32_t *dst = (volatile uint32_t *)SDRAM_BASE;
            uint32_t words = (uint32_t)(&__cold_end - &__cold_start);
            if (words > 0u && words <= max_words) {
                cold_copy_words(dst, src, words);
                __asm__ volatile("dsb" ::: "memory");
                if (dst[0] == COLD_MAGIC && dst[words - 1u] == src[words - 1u]) {
                    cold_arm_mpu();
                    g_cold = 1;
                    g_ext_itcm = ext_itcm_load(src, src_words);
                    SCB_CACHE_ICIALLU = 0;
                    __asm__ volatile("dsb\nisb" ::: "memory");
                }
            }
        }
    }

    if (!g_cold) cold_arm_mpu();
    dcache_enable();

    g_bump = (uint8_t *)(SDRAM_BASE + SDRAM_COLD_RESERVE);
    g_bump_end = (uint8_t *)(SDRAM_BASE + SDRAM_SIZE);
    g_ok = 1;
#ifdef TONEX_ONE_PLUS_BLE_CENTRAL
    if (g_cold) sdram_load_cybt_hcd_cold(from_preload);
#endif
    return 1;
}

int cold_exec_ping(uint32_t *token_out) {
    if (!g_ok || !token_out) return 0;
    if (*(volatile uint32_t *)SDRAM_BASE != COLD_MAGIC) return 0;
    uintptr_t addr = (uintptr_t)cold_ping_token & ~(uintptr_t)1u;
    if (addr < SDRAM_BASE || addr >= SDRAM_BASE + SDRAM_COLD_RESERVE) return 2;
    __asm__ volatile("dsb\nisb" ::: "memory");
    uint32_t (*fn)(void) = (uint32_t (*)(void))(addr | 1u);
    *token_out = fn();
    return 1;
}

int sdram_ok(void) {
    return g_ok;
}

int sdram_is_32mb(void) {
    return g_is_32mb;
}

int cold_code_ready(void) {
    return g_cold;
}

void *sdram_alloc(size_t bytes) {
    if (!g_ok || bytes == 0) return 0;
    uintptr_t p = ((uintptr_t)g_bump + 31u) & ~(uintptr_t)31u;
    if (p + bytes < p || (uint8_t *)(p + bytes) > g_bump_end) return 0;
    g_bump = (uint8_t *)(p + bytes);
    return (void *)p;
}

size_t sdram_bytes_free(void) {
    if (!g_ok) return 0;
    uintptr_t p = ((uintptr_t)g_bump + 31u) & ~(uintptr_t)31u;
    if ((uint8_t *)p >= g_bump_end) return 0;
    return (size_t)(g_bump_end - (uint8_t *)p);
}

COLD_TEXT uint32_t sdram_march(uint32_t offset, uint32_t nbytes) {
    if (!g_ok) return 0xFFFFFFFFu;
    offset &= ~3u;
    nbytes &= ~3u;
    if (nbytes == 0u || offset >= SDRAM_SIZE || nbytes > (SDRAM_SIZE - offset)) return 0xFFFFFFFFu;
    /* Refuse to march over .text.cold or ANY allocated SDRAM pool (preset store, looper, delay, etc.). */
    uint32_t alloc_off = (g_bump && (uintptr_t)g_bump > (uintptr_t)SDRAM_BASE)
        ? (uint32_t)((uintptr_t)g_bump - (uintptr_t)SDRAM_BASE)
        : SDRAM_COLD_RESERVE;
    if (alloc_off < SDRAM_COLD_RESERVE) alloc_off = SDRAM_COLD_RESERVE;
    if (offset < alloc_off) return 0xFFFFFFFFu;
    /* Cap so a MIDI round-trip stays responsive (~a few MB max). */
    if (nbytes > 0x200000u) nbytes = 0x200000u;

    volatile uint32_t *p = (volatile uint32_t *)(SDRAM_BASE + offset);
    uint32_t n = nbytes / 4u;
    uint32_t errs = 0;
    for (uint32_t i = 0; i < n; i++) {
        uint32_t pat = (i * 2654435761u) ^ (0xC3A5A55Au + offset);
        p[i] = pat;
    }
    __asm__ volatile("dsb" ::: "memory");
    for (uint32_t i = 0; i < n; i++) {
        uint32_t pat = (i * 2654435761u) ^ (0xC3A5A55Au + offset);
        if (p[i] != pat) errs++;
        p[i] = ~pat;
    }
    __asm__ volatile("dsb" ::: "memory");
    for (uint32_t i = 0; i < n; i++) {
        uint32_t pat = (i * 2654435761u) ^ (0xC3A5A55Au + offset);
        if (p[i] != ~pat) errs++;
    }
    return errs;
}
