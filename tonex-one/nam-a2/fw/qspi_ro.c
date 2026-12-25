/* QSPI NOR Flash Driver for MIMXRT1061 (NXP Boot ROM FlexSPI NOR API @ 0x0020_001C).
 *
 * - Read-only backup + double-pass SHA-256 verification.
 * - Verified 4 KB sector erase/program with smart identical-sector skip & bit-exact read-back verify.
 * - Clean-room: treats flash contents as opaque bytes; never inspects stock firmware.
 */

#include "qspi_ro.h"
#include "codec.h"
#include "sdram.h"
#include "../deps/imxrt.h"
#include <stddef.h>

extern void *memcpy(void *dst, const void *src, size_t n);
extern void *memset(void *dst, int c, size_t n);
extern int   memcmp(const void *a, const void *b, size_t n);

/* ── NXP i.MX RT106x ROM API (Table at 0x0020_001C) ──────────────────────── */

typedef struct {
    uint32_t option0;
    uint32_t option1;
} rom_serial_nor_opt_t;

/* Must match NXP fsl_romapi.h flexspi_xfer_t exactly (36 bytes): seqId/seqNum are 32-bit and the
 * C bool isParallelModeEnable is padded to 4 bytes. A byte-packed layout makes the ROM read
 * rxBuffer/rxSize from past the end of this struct (stack garbage) and spin forever waiting for
 * that many bytes (the FW v1.2.7 "Failed to request QSPI FCB" hang). */
typedef struct {
    uint32_t operation;            /* 0=Command, 1=Config, 2=Write, 3=Read */
    uint32_t baseAddress;
    uint32_t seqId;
    uint32_t seqNum;
    uint8_t  isParallelModeEnable; /* C bool */
    uint8_t  pad0[3];
    uint32_t *txBuffer;
    uint32_t txSize;
    uint32_t *rxBuffer;
    uint32_t rxSize;
} rom_flexspi_xfer_t;
_Static_assert(sizeof(rom_flexspi_xfer_t) == 36u, "flexspi_xfer_t must be 36 bytes");
_Static_assert(offsetof(rom_flexspi_xfer_t, txBuffer) == 20u, "flexspi_xfer_t.txBuffer offset");
_Static_assert(offsetof(rom_flexspi_xfer_t, rxBuffer) == 28u, "flexspi_xfer_t.rxBuffer offset");

/* Exact NXP flexspi_nor_config_t layout is 512 bytes (128 x u32):
 *   memConfig.sflashA1Size is at byte offset 0x050 (word 20).
 *   memConfig.lookupTable  is at byte offset 0x080 (word 32..95).
 *   pageSize               is at byte offset 0x1C0 (word 112). */
typedef struct {
    uint32_t words[128];
} rom_flexspi_nor_cfg_t;

typedef struct {
    uint32_t version;
    int32_t  (*init)(uint32_t instance, rom_flexspi_nor_cfg_t *config);
    int32_t  (*program)(uint32_t instance, rom_flexspi_nor_cfg_t *config, uint32_t dst_addr, const uint32_t *src);
    int32_t  (*erase_all)(uint32_t instance, rom_flexspi_nor_cfg_t *config);
    int32_t  (*erase)(uint32_t instance, rom_flexspi_nor_cfg_t *config, uint32_t start, uint32_t length);
    int32_t  (*read)(uint32_t instance, rom_flexspi_nor_cfg_t *config, uint32_t *dst, uint32_t start, uint32_t length);
    void     (*clear_cache)(uint32_t instance);
    int32_t  (*xfer)(uint32_t instance, rom_flexspi_xfer_t *xfer);
    int32_t  (*update_lut)(uint32_t instance, uint32_t seqIndex, const uint32_t *lutBase, uint32_t seqNumber);
    int32_t  (*get_config)(uint32_t instance, rom_flexspi_nor_cfg_t *config, rom_serial_nor_opt_t *option);
} rom_flexspi_nor_api_t;

typedef struct {
    uint32_t version;
    const char *copyright;
    void (*runBootloader)(void *arg);
    const uint32_t *reserved0;
    const rom_flexspi_nor_api_t *flexspiNorDriver;
} rom_bootloader_tree_t;

static inline const rom_bootloader_tree_t *rom_tree(void) {
    return *(const rom_bootloader_tree_t *const *)0x0020001Cu;
}

void rom_enter_serial_downloader(void) {
    const rom_bootloader_tree_t *tree = rom_tree();
    if (!tree || !tree->runBootloader) return;
    /* run_bootloader_ctx_t: tag 0xEB, boot mode 1 = serial downloader, interface 1 = USB */
    static uint32_t arg;
    arg = 0xEB110000u;
    tree->runBootloader(&arg);
}

#define LUT_CMD_SDR   0x01u
#define LUT_RADDR_SDR 0x02u
#define LUT_READ_SDR  0x09u
#define LUT_DUMMY_SDR 0x0Cu
#define LUT_STOP      0x00u
#define LUT_PAD1      0x00u
#define LUT_OP(inst, pad, op) (((uint32_t)(inst) << 10) | ((uint32_t)(pad) << 8) | (uint32_t)(op))
#define LUT_PAIR(i0, p0, o0, i1, p1, o1) (LUT_OP(i0, p0, o0) | (LUT_OP(i1, p1, o1) << 16))

static rom_flexspi_nor_cfg_t g_rom_fcb __attribute__((aligned(4)));
static rom_flexspi_nor_cfg_t g_nor_cfg __attribute__((aligned(4)));
static qspi_ro_info_t        g_info;
#ifndef QSPI_READ_ONLY
static uint8_t               g_writes_allowed = 0u; /* qspi_ro_allow_writes (v1.3.74) */
#endif
static uint8_t               g_read_mode = QSPI_MODE_QUAD;
static uint8_t               g_sr[3] = { 0xFFu, 0xFFu, 0xFFu };
/* Two 4 KB QSPI scratch/verify sector buffers allocated in external SDRAM via qspi_ro_alloc_buffers()
 * (before looper_init()) so DTCM keeps full stack headroom for DSP + flash-hold saves. */
static uint8_t              *g_verify_sec = (uint8_t *)0;
static uint8_t              *g_pad_sec    = (uint8_t *)0;

/* CRC-32 table (v1.3.70): the Step 2 backup takes ~2 CRCs of the whole chip. */
static uint32_t *g_crc_lut  = (uint32_t *)0;

void qspi_ro_alloc_buffers(void) {
    if (!g_verify_sec) g_verify_sec = (uint8_t *)sdram_alloc(4096u);
    if (!g_pad_sec)    g_pad_sec    = (uint8_t *)sdram_alloc(4096u);
    if (!g_crc_lut) {
        g_crc_lut = (uint32_t *)sdram_alloc(256u * 4u);
        if (g_crc_lut) {
            for (uint32_t i = 0; i < 256u; i++) {
                uint32_t c = i;
                for (int b = 0; b < 8; b++) c = (c >> 1) ^ (0xEDB88320u & (uint32_t)-(int32_t)(c & 1u));
                g_crc_lut[i] = c;
            }
        }
    }
}

static void read_jedec_id_via_rom(const rom_flexspi_nor_api_t *api, uint8_t out3[3]) {
    out3[0] = out3[1] = out3[2] = 0;
    uint32_t lut[4] = {
        LUT_PAIR(LUT_CMD_SDR, LUT_PAD1, 0x9Fu, LUT_READ_SDR, LUT_PAD1, 4u),
        LUT_PAIR(LUT_STOP, LUT_PAD1, 0u, LUT_STOP, LUT_PAD1, 0u),
        0u, 0u
    };
    uint32_t rx_word = 0;
    rom_flexspi_xfer_t xf;
    memset(&xf, 0, sizeof(xf));
    xf.operation   = 3u; /* kFlexSpiOperation_Read */
    xf.baseAddress = 0u;
    xf.seqId       = 14u;
    xf.seqNum      = 1u;
    xf.rxBuffer    = &rx_word;
    xf.rxSize      = 4u;

    __asm__ volatile("cpsid i" ::: "memory");
    int32_t rc = api->update_lut(0u, 14u, lut, 1u);
    if (rc == 0) rc = api->xfer(0u, &xf);
    __asm__ volatile("cpsie i" ::: "memory");

    if (rc == 0) {
        out3[0] = (uint8_t)(rx_word & 0xFFu);
        out3[1] = (uint8_t)((rx_word >> 8) & 0xFFu);
        out3[2] = (uint8_t)((rx_word >> 16) & 0xFFu);
    }
}

static uint8_t read_sr_via_rom(const rom_flexspi_nor_api_t *api, uint8_t cmd) {
    uint32_t lut[4] = {
        LUT_PAIR(LUT_CMD_SDR, LUT_PAD1, cmd, LUT_READ_SDR, LUT_PAD1, 4u),
        LUT_PAIR(LUT_STOP, LUT_PAD1, 0u, LUT_STOP, LUT_PAD1, 0u),
        0u, 0u
    };
    uint32_t rx_word = 0xFFFFFFFFu;
    rom_flexspi_xfer_t xf;
    memset(&xf, 0, sizeof(xf));
    xf.operation   = 3u; /* kFlexSpiOperation_Read */
    xf.baseAddress = 0u;
    xf.seqId       = 14u;
    xf.seqNum      = 1u;
    xf.rxBuffer    = &rx_word;
    xf.rxSize      = 4u;

    __asm__ volatile("cpsid i" ::: "memory");
    int32_t rc = api->update_lut(0u, 14u, lut, 1u);
    if (rc == 0) rc = api->xfer(0u, &xf);
    __asm__ volatile("cpsie i" ::: "memory");

    return (rc == 0) ? (uint8_t)(rx_word & 0xFFu) : 0xFFu;
}

static void qspi_delay_cycles(uint32_t cycles) {
    uint32_t t0 = ARM_DWT_CYCCNT;
    while ((uint32_t)(ARM_DWT_CYCCNT - t0) < cycles) {}
}

/* Holds SD_B1_10 (/WP, I2C SDA) and SD_B1_11 (/HOLD|/RESET, I2C SCL) solidly HIGH in 1-1-1 SPI
 * mode: keeps Winbond W25Q128JV-IM (EF7018) /WP & /HOLD|/RESET deasserted even when QE=0 and
 * leaves the shared AK4619VN I2C bus completely idle HIGH. */
static void qspi_pin_wp_hold_high(void) {
#ifdef TONEX_ONE_PLUS
    const uint32_t PAD_HI = (1u << 16) | (3u << 14) | (1u << 13) | (1u << 12) | (4u << 3);
    GPIO1_DR   |= (1u << 26) | (1u << 27);
    GPIO1_GDIR |= (1u << 26) | (1u << 27);
    IOMUXC_SW_MUX_CTL_PAD_GPIO_AD_B1_10 = 0x15u;
    IOMUXC_SW_PAD_CTL_PAD_GPIO_AD_B1_10 = PAD_HI;
    IOMUXC_SW_MUX_CTL_PAD_GPIO_AD_B1_11 = 0x15u;
    IOMUXC_SW_PAD_CTL_PAD_GPIO_AD_B1_11 = PAD_HI;
    qspi_delay_cycles(600000u);
#else
    const uint32_t PAD_SDA_PU = (1u << 16) | (3u << 14) | (1u << 13) | (1u << 12) | (1u << 11) | (2u << 3);
    const uint32_t PAD_SCL_HI = (1u << 16) | (3u << 14) | (1u << 13) | (1u << 12) | (4u << 3);
    GPIO3_DR   |= (1u << 10) | (1u << 11);
    GPIO3_GDIR &= ~(1u << 10); /* SDA open-drain + 22k PU + ext PU -> HIGH with zero I2C contention */
    GPIO3_GDIR |=  (1u << 11); /* SCL (/HOLD|/RESET) driven solidly HIGH (3.3 V) */
    IOMUXC_SW_MUX_CTL_PAD_GPIO_SD_B1_10 = 0x15u;
    IOMUXC_SW_PAD_CTL_PAD_GPIO_SD_B1_10 = PAD_SDA_PU;
    IOMUXC_SW_MUX_CTL_PAD_GPIO_SD_B1_11 = 0x15u;
    IOMUXC_SW_PAD_CTL_PAD_GPIO_SD_B1_11 = PAD_SCL_HI;
    qspi_delay_cycles(600000u); /* 1 ms settle (> 30 us Winbond tRST if /RESET had pulsed) */
#endif
}

int qspi_ro_init(qspi_ro_info_t *out_info) {
    if (!codec_board_confirmed() || !sdram_ok()) return 0;
#if defined(TONEX_ONE_PLUS) || defined(TONEX_PEDAL_IK129)
    if (!sdram_is_32mb()) return 0;
#else
    if (sdram_is_32mb()) return 0;
#endif
    const rom_bootloader_tree_t *tree = rom_tree();
    if (!tree || !tree->flexspiNorDriver) return 0;
    const rom_flexspi_nor_api_t *api = tree->flexspiNorDriver;

    g_read_mode = QSPI_MODE_QUAD;
    g_sr[0] = g_sr[1] = g_sr[2] = 0xFFu;
    uint32_t saved_pit_bits = CCM_CSCMR1 & 0x7Fu;

#ifdef TONEX_ONE_PLUS
    static const rom_serial_nor_opt_t OPTS[2] = {
        { 0xC1000001u, 0x00010000u }, /* Tag=0xC, option_size=1, 30 MHz, secondary pinmux (AD_B1_09..15) */
        { 0xC1000000u, 0x00010000u }, /* Tag=0xC, option_size=1, Default Serial NOR, secondary pinmux */
    };
#else
    static const rom_serial_nor_opt_t OPTS[2] = {
        { 0xC0000001u, 0u }, /* Tag=0xC, Quad/SFDP, 30 MHz */
        { 0xC0000000u, 0u }, /* Tag=0xC, Default Serial NOR, 30 MHz */
    };
#endif
    int ok = 0;
    for (int i = 0; i < 2; i++) {
        memset(&g_nor_cfg, 0, sizeof(g_nor_cfg));
        rom_serial_nor_opt_t opt = OPTS[i];
        __asm__ volatile("cpsid i" ::: "memory");
        int32_t rc = api->get_config(0u, &g_nor_cfg, &opt);
        if (rc == 0) rc = api->init(0u, &g_nor_cfg);
        CCM_CSCMR1 = (CCM_CSCMR1 & ~0x7Fu) | saved_pit_bits;
        __asm__ volatile("cpsie i" ::: "memory");
        if (rc == 0) {
            ok = 1;
            break;
        }
    }

    if (!ok) return 0;
    memcpy(&g_rom_fcb, &g_nor_cfg, sizeof(g_rom_fcb));

    uint32_t sz = g_nor_cfg.words[20];  /* memConfig.sflashA1Size at offset 0x050 */
    uint32_t pg = g_nor_cfg.words[112]; /* pageSize at offset 0x1C0 */
    if (pg == 0u || pg > 4096u) pg = 256u;

    uint8_t jedec[3] = { 0, 0, 0 };
    read_jedec_id_via_rom(api, jedec);
    g_sr[0] = read_sr_via_rom(api, 0x05u);
    g_sr[1] = read_sr_via_rom(api, 0x35u);
    g_sr[2] = read_sr_via_rom(api, 0x15u);

    if (jedec[0] != 0x00u && jedec[0] != 0xFFu && jedec[2] >= 0x13u && jedec[2] <= 0x1Au) {
        uint32_t jedec_sz = 1u << jedec[2];
        if (sz == 0u || sz > (64u * 1024u * 1024u)) {
            sz = jedec_sz;
        }
    }
    if (sz == 0u) return 0;

    g_info.rom_version = tree->version;
    g_info.flash_size  = sz;
    g_info.page_size   = (uint16_t)pg;
    g_info.jedec_mfg   = jedec[0];
    g_info.jedec_type  = jedec[1];
    g_info.jedec_cap   = jedec[2];
    g_info.ready       = 1u;

    /* Winbond (0xEF) / GigaDevice (0xC8) with QE=0 (e.g. factory W25Q128JV-IM EF7018):
     * Quad mode (0xEB) would drive DATA3 (/HOLD|/RESET) low and read garbage. Switch straight
     * to true 1-1-1 SPI Fast Read with SD_B1_10/11 held HIGH before reading flash at all!
     * The W25Q128JV (EF7018) misreads in Quad with QE=1 too: a ToneX One at 0x0014052C, and a
     * TONEX Pedal returned 0xFF in most words' last byte (#32). 0x2E and 0x41 already skip Quad
     * on it; now every read after 0x40 does as well. */
    const int w25q128jv = jedec[0] == 0xEFu && jedec[1] == 0x70u && jedec[2] == 0x18u;
    if (w25q128jv ||
        ((jedec[0] == 0xEFu || jedec[0] == 0xC8u) && g_sr[1] != 0xFFu && ((g_sr[1] & 0x02u) == 0u))) {
        if (!qspi_ro_set_mode(QSPI_MODE_1BIT_FAST)) {
            g_info.ready = 0u;
            return 0;
        }
    }

    g_info.openrig_installed = (uint8_t)qspi_is_openrig_installed();

    if (out_info) *out_info = g_info;
    return 1;
}

const qspi_ro_info_t *qspi_ro_get_info(void) {
    return &g_info;
}

const uint8_t *qspi_get_fcb_512(void) {
    return (const uint8_t *)&g_nor_cfg;
}

int qspi_is_openrig_installed(void) {
    if (!g_info.ready) return 0;
    uint32_t magic = 0u;
    if (!qspi_ro_read(QSPI_OPENRIG_MAGIC_OFF, (uint8_t *)&magic, 4u)) return 0;
    return (magic == QSPI_OPENRIG_MAGIC) ? 1 : 0;
}

int qspi_ro_set_mode(uint8_t mode) {
    if (!g_info.ready || mode >= QSPI_MODE_COUNT) return 0;
    const rom_bootloader_tree_t *tree = rom_tree();
    if (!tree || !tree->flexspiNorDriver) return 0;
    const rom_flexspi_nor_api_t *api = tree->flexspiNorDriver;

    uint32_t saved_pit_bits = CCM_CSCMR1 & 0x7Fu;
    memcpy(&g_nor_cfg, &g_rom_fcb, sizeof(g_nor_cfg));

    if (mode != QSPI_MODE_QUAD) {
        uint8_t *fcb = (uint8_t *)&g_nor_cfg;
        uint8_t addr_bits = (g_info.flash_size > (16u * 1024u * 1024u)) ? 32u : 24u;
        /* readSampleClkSrc: 0=Internal, 1=DQS */
        fcb[0x0C] = (mode == QSPI_MODE_1BIT_STD_INT || mode == QSPI_MODE_1BIT_STD_IP) ? 0u : 1u;
        fcb[0x0D] = 3u; /* csHoldTime */
        fcb[0x0E] = 3u; /* csSetupTime */
        fcb[0x10] = 0u; /* deviceModeCfgEnable = 0 (strictly read-only) */
        fcb[0x1C] = 0u; /* configCmdEnable = 0 (strictly read-only) */
        fcb[0x45] = 1u; /* sflashPadType = 1 (1-pad SPI) */
        fcb[0x46] = 1u; /* serialClkFreq = 1 (30 MHz base) */

        if (mode == QSPI_MODE_1BIT_FAST) {
            uint8_t cmd = (addr_bits == 32u) ? 0x0Cu : 0x0Bu; /* Fast Read, 8 dummy cycles */
            g_nor_cfg.words[32] = LUT_PAIR(LUT_CMD_SDR,   LUT_PAD1, cmd, LUT_RADDR_SDR, LUT_PAD1, addr_bits);
            g_nor_cfg.words[33] = LUT_PAIR(LUT_DUMMY_SDR, LUT_PAD1, 8u,  LUT_READ_SDR,  LUT_PAD1, 4u);
            g_nor_cfg.words[34] = LUT_PAIR(LUT_STOP,      LUT_PAD1, 0u,  LUT_STOP,      LUT_PAD1, 0u);
            g_nor_cfg.words[35] = 0u;
        } else {
            uint8_t cmd = (addr_bits == 32u) ? 0x13u : 0x03u; /* Standard Read, 0 dummy cycles */
            g_nor_cfg.words[32] = LUT_PAIR(LUT_CMD_SDR,   LUT_PAD1, cmd, LUT_RADDR_SDR, LUT_PAD1, addr_bits);
            g_nor_cfg.words[33] = LUT_PAIR(LUT_READ_SDR,  LUT_PAD1, 4u,  LUT_STOP,      LUT_PAD1, 0u);
            g_nor_cfg.words[34] = 0u;
            g_nor_cfg.words[35] = 0u;
        }
    }

    __asm__ volatile("cpsid i" ::: "memory");
    int32_t rc = api->init(0u, &g_nor_cfg);
    CCM_CSCMR1 = (CCM_CSCMR1 & ~0x7Fu) | saved_pit_bits;
    if (rc == 0 && (mode == QSPI_MODE_1BIT_STD_INT || mode == QSPI_MODE_1BIT_STD_DQS ||
                    mode == QSPI_MODE_1BIT_STD_IP)) {
        /* Divide FlexSPI serial clock to max post-divider (/8) for generous setup/hold margin. */
        FLEXSPI_MCR0 |= FLEXSPI_MCR0_MDIS;
        CCM_CSCMR1 = (CCM_CSCMR1 & ~(7u << 23)) | (7u << 23);
        qspi_delay_cycles(6000u);
        FLEXSPI_MCR0 &= ~FLEXSPI_MCR0_MDIS;
        FLEXSPI_MCR0 |= FLEXSPI_MCR0_SWRESET;
        for (uint32_t t = 0; t < 100000u && (FLEXSPI_MCR0 & FLEXSPI_MCR0_SWRESET); t++) {}
    }
    if (rc == 0 && api->clear_cache) api->clear_cache(0u);
    __asm__ volatile("cpsie i" ::: "memory");
    if (rc != 0) return 0;

    if (mode != QSPI_MODE_QUAD) {
        qspi_pin_wp_hold_high();
    }
    g_read_mode = mode;
    return 1;
}

uint8_t qspi_ro_get_mode(void) {
    return g_read_mode;
}

void qspi_ro_get_sr(uint8_t out3[3]) {
    if (out3) memcpy(out3, g_sr, sizeof g_sr);
}

void qspi_ro_reclaim_pins(void) {
    if (g_read_mode != QSPI_MODE_QUAD) {
        qspi_pin_wp_hold_high();
    }
}

#define QSPI_AHB_BASE 0x60000000u

/* 0 = READADDROPT off (aligned AHB start); 1 = READADDROPT on. Flipped between sector passes. */
static uint8_t g_ahb_readaddropt = 0u;

static void qspi_flexspi_wait_idle(void) {
    for (uint32_t t = 0; t < 100000u; t++) {
        uint32_t s = FLEXSPI_STS0;
        if ((s & FLEXSPI_STS0_ARBIDLE) && (s & FLEXSPI_STS0_SEQIDLE)) return;
    }
}

/* FlexSPI AHB window read (issue #3 / EF7018): byte-at-a-time AHB loads can leave the RX
 * buffer in a partial state; aligned word / 32-byte bursts + idle wait + RX-buf prefetch off
 * match how the ROM expects the AHB window to be used. READADDROPT is optional (toggled by
 * the stable-SHA caller). Still no synthesized bytes - callers double-read and fail closed. */
static int qspi_ro_read_ahb(uint32_t offset, uint8_t *dst, uint32_t len) {
    uint32_t saved_ahbcr = FLEXSPI_AHBCR;
    uint32_t saved_mcr2 = FLEXSPI_MCR2;
    uint32_t saved_buf0 = FLEXSPI_AHBRXBUF0CR0;
    uint32_t saved_buf1 = FLEXSPI_AHBRXBUF1CR0;
    uint32_t saved_buf2 = FLEXSPI_AHBRXBUF2CR0;
    uint32_t saved_buf3 = FLEXSPI_AHBRXBUF3CR0;

    qspi_flexspi_wait_idle();
    /* Clear AHB buffers when FlexSPI goes idle. Do NOT MDIS here on every sector: that plus
     * long IRQ-masked copies was correlated with USB drop mid-SHA (issue #3 timeout reports). */
    FLEXSPI_MCR2 = saved_mcr2 | FLEXSPI_MCR2_CLRAHBBUFOPT;

    uint32_t ahbcr = saved_ahbcr &
                     ~(FLEXSPI_AHBCR_PREFETCHEN | FLEXSPI_AHBCR_CACHABLEEN | FLEXSPI_AHBCR_BUFFERABLEEN);
    if (g_ahb_readaddropt) ahbcr |= FLEXSPI_AHBCR_READADDROPT;
    else ahbcr &= ~FLEXSPI_AHBCR_READADDROPT;
    FLEXSPI_AHBCR = ahbcr;

    /* Individual AHB RX buffers: no prefetch; buf0 takes the whole AHB traffic. */
    FLEXSPI_AHBRXBUF0CR0 = (saved_buf0 & ~(FLEXSPI_AHBRXBUFCR0_PREFETCHEN | FLEXSPI_AHBRXBUFCR0_BUFSZ_MASK))
                           | FLEXSPI_AHBRXBUFCR0_BUFSZ(0xFFu);
    FLEXSPI_AHBRXBUF1CR0 = saved_buf1 & ~FLEXSPI_AHBRXBUFCR0_PREFETCHEN;
    FLEXSPI_AHBRXBUF2CR0 = saved_buf2 & ~FLEXSPI_AHBRXBUFCR0_PREFETCHEN;
    FLEXSPI_AHBRXBUF3CR0 = saved_buf3 & ~FLEXSPI_AHBRXBUFCR0_PREFETCHEN;

    __asm__ volatile("dsb" ::: "memory");
    /* IRQs stay enabled: USB must service SOFs during multi-second Step 2 hashes. */

    uint32_t done = 0u;
    /* Head: bring dst/offset to 4-byte alignment with 32-bit AHB loads when possible. */
    while (done < len && (((offset + done) & 3u) != 0u || (((uintptr_t)(dst + done)) & 3u) != 0u)) {
        dst[done] = *(const volatile uint8_t *)(QSPI_AHB_BASE + offset + done);
        done++;
    }
    /* Body: 32-byte (8 x u32) bursts, then leftover words. */
    while ((len - done) >= 32u) {
        const volatile uint32_t *src = (const volatile uint32_t *)(QSPI_AHB_BASE + offset + done);
        uint32_t *out = (uint32_t *)(dst + done);
        out[0] = src[0]; out[1] = src[1]; out[2] = src[2]; out[3] = src[3];
        out[4] = src[4]; out[5] = src[5]; out[6] = src[6]; out[7] = src[7];
        done += 32u;
    }
    while ((len - done) >= 4u) {
        *(uint32_t *)(dst + done) = *(const volatile uint32_t *)(QSPI_AHB_BASE + offset + done);
        done += 4u;
    }
    while (done < len) {
        dst[done] = *(const volatile uint8_t *)(QSPI_AHB_BASE + offset + done);
        done++;
    }

    qspi_flexspi_wait_idle();

    FLEXSPI_AHBRXBUF0CR0 = saved_buf0;
    FLEXSPI_AHBRXBUF1CR0 = saved_buf1;
    FLEXSPI_AHBRXBUF2CR0 = saved_buf2;
    FLEXSPI_AHBRXBUF3CR0 = saved_buf3;
    FLEXSPI_AHBCR = saved_ahbcr;
    FLEXSPI_MCR2 = saved_mcr2;
    return 1;
}

/* ROM IP FIFO reads for mode 4 and as fallback if AHB is unavailable. */
static int qspi_ro_read_ip(uint32_t offset, uint8_t *dst, uint32_t len) {
    const rom_bootloader_tree_t *tree = rom_tree();
    if (!tree || !tree->flexspiNorDriver) return 0;
    const rom_flexspi_nor_api_t *api = tree->flexspiNorDriver;

    uint32_t tmp[32]; /* 128 bytes - FlexSPI RX FIFO */
    uint32_t done = 0u;
    while (done < len) {
        uint32_t chunk = len - done;
        if (chunk > sizeof(tmp)) chunk = sizeof(tmp);
        uint32_t aligned_len = (chunk + 3u) & ~3u;
        int32_t rc = api->read(0u, &g_nor_cfg, tmp, offset + done, aligned_len);
        if (rc != 0) {
            return 0;
        }
        memcpy(dst + done, tmp, chunk);
        done += chunk;
    }
    return 1;
}

static int qspi_ro_read_valid(uint32_t offset, uint8_t *dst, uint32_t len) {
    return g_info.ready && dst && len != 0u &&
           offset < g_info.flash_size && len <= g_info.flash_size - offset;
}

int qspi_ro_read(uint32_t offset, uint8_t *dst, uint32_t len) {
    if (!qspi_ro_read_valid(offset, dst, len)) return 0;
    if (g_read_mode == QSPI_MODE_1BIT_STD_IP) return qspi_ro_read_ip(offset, dst, len);
    if (qspi_ro_read_ahb(offset, dst, len)) return 1;
    return qspi_ro_read_ip(offset, dst, len);
}

int qspi_ro_read_alt(uint32_t offset, uint8_t *dst, uint32_t len, uint8_t alt) {
    if (g_read_mode == QSPI_MODE_1BIT_STD_IP) {
        if (!qspi_ro_read_valid(offset, dst, len)) return 0;
        if (alt != 0u) qspi_ro_pause_us(200u);
        return qspi_ro_read_ip(offset, dst, len);
    }
    g_ahb_readaddropt = alt ? 1u : 0u;
    int ok = qspi_ro_read(offset, dst, len);
    g_ahb_readaddropt = 0u;
    return ok;
}

void qspi_ro_pause_us(uint32_t us) {
    qspi_delay_cycles(us * 600u);
}

int qspi_ro_quick_probe(uint32_t *diff_off, uint32_t *w1, uint32_t *w2, void (*keepalive_cb)(void)) {
    if (!g_info.ready || g_info.flash_size < 4096u || !g_verify_sec || !g_pad_sec) return 0;
    uint32_t sz = g_info.flash_size;
    uint32_t bases[5] = { 0u, 0x00140000u, sz / 4u, sz / 2u, (sz / 4u) * 3u };
    for (int r = 0; r < 5; r++) {
        uint32_t base = bases[r] & ~4095u;
        if (base >= sz) continue;
        for (uint32_t k = 0; k < 16u; k++) { /* 16 x 4 KB = 64 KB per region (320 KB total) */
            uint32_t off = base + k * 4096u;
            if (off + 4096u > sz) break;
            if (!qspi_ro_read_alt(off, g_verify_sec, 4096u, 0u)) return 0;
            if (!qspi_ro_read_alt(off, g_pad_sec, 4096u, 1u)) return 0;
            const uint32_t *a = (const uint32_t *)g_verify_sec;
            const uint32_t *b = (const uint32_t *)g_pad_sec;
            for (uint32_t j = 0; j < 1024u; j++) {
                if (a[j] != b[j]) {
                    if (diff_off) *diff_off = off + j * 4u;
                    if (w1) *w1 = a[j];
                    if (w2) *w2 = b[j];
                    return 0;
                }
            }
            if (keepalive_cb) keepalive_cb();
        }
    }
    return 1;
}

static void put_u32_le(uint8_t *p, uint32_t v) {
    p[0] = (uint8_t)(v & 0xFFu);
    p[1] = (uint8_t)((v >> 8) & 0xFFu);
    p[2] = (uint8_t)((v >> 16) & 0xFFu);
    p[3] = (uint8_t)((v >> 24) & 0xFFu);
}

void qspi_ro_pack_diag(uint8_t out32[32], uint8_t fw_maj, uint8_t fw_min, uint8_t fw_pat,
                       uint8_t tried_mask, uint8_t fail_stage,
                       uint32_t diff_off, uint32_t w1, uint32_t w2) {
    out32[0]  = 'Q'; out32[1] = 'D'; out32[2] = 'B'; out32[3] = 'G';
    out32[4]  = fw_maj;
    out32[5]  = fw_min;
    out32[6]  = fw_pat;
    out32[7]  = tried_mask;
    out32[8]  = g_sr[0];
    out32[9]  = g_sr[1];
    out32[10] = g_sr[2];
    out32[11] = fail_stage;
    put_u32_le(out32 + 12, diff_off);
    put_u32_le(out32 + 16, w1);
    put_u32_le(out32 + 20, w2);
    /* Pack AHBCR in the high half of the former CSCMR1 slot's neighbor: keep CSCMR1,
     * replace MCR0 with AHBCR so Diag can show READADDROPT / prefetch bits (issue #3). */
    put_u32_le(out32 + 24, CCM_CSCMR1);
    put_u32_le(out32 + 28, FLEXSPI_AHBCR);
}

#ifdef QSPI_READ_ONLY
/* Read-only build (the TONEX Pedal's, v1.3.74-pedal.2): reads for the stock backup only. No erase or
 * program code is compiled in at all, whatever main.c asks, so this firmware cannot change its flash. */
void qspi_ro_allow_writes(int allow) { (void)allow; }

int qspi_write_sector_verified(uint32_t offset, const uint8_t *data, uint32_t len) {
    (void)offset; (void)data; (void)len;
    return 0;
}
#else
void qspi_ro_allow_writes(int allow) {
    g_writes_allowed = allow ? 1u : 0u;
}

int qspi_write_sector_verified(uint32_t offset, const uint8_t *data, uint32_t len) {
    if (!g_writes_allowed) return 0; /* not confirmed on its own pedal (qspi_ro_allow_writes) */
    if (!g_info.ready || !data || len == 0u || len > 4096u || !g_verify_sec || !g_pad_sec) return 0;
    if ((offset & 0xFFFu) != 0u) return 0; /* must be 4 KB sector aligned */
    if (offset >= g_info.flash_size || (g_info.flash_size - offset) < 4096u) return 0;

    const rom_bootloader_tree_t *tree = rom_tree();
    if (!tree || !tree->flexspiNorDriver) return 0;
    const rom_flexspi_nor_api_t *api = tree->flexspiNorDriver;

    /* Build full 4096-byte target sector (0xFF padded for partial tail sectors) */
    memcpy(g_pad_sec, data, len);
    if (len < 4096u) {
        memset(g_pad_sec + len, 0xFF, 4096u - len);
    }

    /* Smart-skip check: if flash sector already matches target byte-for-byte, skip erase+program! */
    if (qspi_ro_read(offset, g_verify_sec, 4096u)) {
        if (memcmp(g_verify_sec, g_pad_sec, 4096u) == 0) {
            return 2; /* SKIPPED_IDENTICAL */
        }
    }

    /* Erase 4 KB sector (~45 ms) with IRQs ENABLED (fw v1.3.56, #35): zero code executes from
     * QSPI (all ISRs live in ITCM/DTCM/OCRAM2 and never touch FlexSPI or SD_B1_10/11), so USB
     * UAC2 SOFs (125 us) and SAI1 keep streaming constant-rate silence with zero dropped packets.
     * Mandatory 4096-byte read-back verification below guarantees write integrity. */
    int32_t rc = api->erase(0u, &g_nor_cfg, offset, 4096u);
    if (rc != 0) return 0;

    /* Program 16 x 256-byte pages (~0.7 ms/page) with IRQs ENABLED. */
    for (uint32_t p = 0u; p < 4096u; p += 256u) {
        /* Skip all-0xFF pages (already erased!) for speed & flash longevity */
        const uint32_t *pw = (const uint32_t *)(g_pad_sec + p);
        int all_ff = 1;
        for (int i = 0; i < 64; i++) {
            if (pw[i] != 0xFFFFFFFFu) { all_ff = 0; break; }
        }
        if (all_ff) continue;

        rc = api->program(0u, &g_nor_cfg, offset + p, pw);
        if (rc != 0) return 0;
    }

    if (api->clear_cache) {
        api->clear_cache(0u);
    }

    /* Mandatory bit-exact read-back verification! */
    if (!qspi_ro_read(offset, g_verify_sec, 4096u)) return 0;
    if (memcmp(g_verify_sec, g_pad_sec, 4096u) != 0) return 0;

    if (offset == (QSPI_OPENRIG_MAGIC_OFF & ~0xFFFu)) {
        g_info.openrig_installed = (uint8_t)qspi_is_openrig_installed();
    }
    return 1;
}
#endif /* QSPI_READ_ONLY */

/* ── Compact FIPS 180-4 SHA-256 ──────────────────────────────────────────── */

typedef struct {
    uint32_t h[8];
    uint64_t total_bits;
    uint8_t  buf[64];
    uint32_t buf_len;
} sha256_ctx_t;

static const uint32_t SHA256_K[64] = {
    0x428a2f98u, 0x71374491u, 0xb5c0fbcfu, 0xe9b5dba5u, 0x3956c25bu, 0x59f111f1u, 0x923f82a4u, 0xab1c5ed5u,
    0xd807aa98u, 0x12835b01u, 0x243185beu, 0x550c7dc3u, 0x72be5d74u, 0x80deb1feu, 0x9bdc06a7u, 0xc19bf174u,
    0xe49b69c1u, 0xefbe4786u, 0x0fc19dc6u, 0x240ca1ccu, 0x2de92c6fu, 0x4a7484aau, 0x5cb0a9dcu, 0x76f988dau,
    0x983e5152u, 0xa831c66du, 0xb00327c8u, 0xbf597fc7u, 0xc6e00bf3u, 0xd5a79147u, 0x06ca6351u, 0x14292967u,
    0x27b70a85u, 0x2e1b2138u, 0x4d2c6dfcu, 0x53380d13u, 0x650a7354u, 0x766a0abbu, 0x81c2c92eu, 0x92722c85u,
    0xa2bfe8a1u, 0xa81a664bu, 0xc24b8b70u, 0xc76c51a3u, 0xd192e819u, 0xd6990624u, 0xf40e3585u, 0x106aa070u,
    0x19a4c116u, 0x1e376c08u, 0x2748774cu, 0x34b0bcb5u, 0x391c0cb3u, 0x4ed8aa4au, 0x5b9cca4fu, 0x682e6ff3u,
    0x748f82eeu, 0x78a5636fu, 0x84c87814u, 0x8cc70208u, 0x90befffau, 0xa4506cebu, 0xbef9a3f7u, 0xc67178f2u,
};

static inline uint32_t ror32(uint32_t x, uint32_t n) {
    return (x >> n) | (x << (32u - n));
}

static void sha256_init(sha256_ctx_t *c) {
    c->h[0] = 0x6a09e667u; c->h[1] = 0xbb67ae85u; c->h[2] = 0x3c6ef372u; c->h[3] = 0xa54ff53au;
    c->h[4] = 0x510e527fu; c->h[5] = 0x9b05688cu; c->h[6] = 0x1f83d9abu; c->h[7] = 0x5be0cd19u;
    c->total_bits = 0;
    c->buf_len = 0;
}

static void sha256_compress(sha256_ctx_t *c, const uint8_t blk[64]) {
    uint32_t w[64];
    for (int i = 0; i < 16; i++) {
        w[i] = ((uint32_t)blk[i * 4] << 24) | ((uint32_t)blk[i * 4 + 1] << 16) |
               ((uint32_t)blk[i * 4 + 2] << 8) | (uint32_t)blk[i * 4 + 3];
    }
    for (int i = 16; i < 64; i++) {
        uint32_t s0 = ror32(w[i - 15], 7) ^ ror32(w[i - 15], 18) ^ (w[i - 15] >> 3);
        uint32_t s1 = ror32(w[i - 2], 17) ^ ror32(w[i - 2], 19) ^ (w[i - 2] >> 10);
        w[i] = w[i - 16] + s0 + w[i - 7] + s1;
    }
    uint32_t a = c->h[0], b = c->h[1], cc = c->h[2], d = c->h[3];
    uint32_t e = c->h[4], f = c->h[5], g = c->h[6], h = c->h[7];
    for (int i = 0; i < 64; i++) {
        uint32_t S1 = ror32(e, 6) ^ ror32(e, 11) ^ ror32(e, 25);
        uint32_t ch = (e & f) ^ ((~e) & g);
        uint32_t t1 = h + S1 + ch + SHA256_K[i] + w[i];
        uint32_t S0 = ror32(a, 2) ^ ror32(a, 13) ^ ror32(a, 22);
        uint32_t maj = (a & b) ^ (a & cc) ^ (b & cc);
        uint32_t t2 = S0 + maj;
        h = g; g = f; f = e; e = d + t1;
        d = cc; cc = b; b = a; a = t1 + t2;
    }
    c->h[0] += a; c->h[1] += b; c->h[2] += cc; c->h[3] += d;
    c->h[4] += e; c->h[5] += f; c->h[6] += g;  c->h[7] += h;
}

static void sha256_update(sha256_ctx_t *c, const uint8_t *data, uint32_t len) {
    c->total_bits += (uint64_t)len * 8u;
    uint32_t i = 0;
    if (c->buf_len > 0u) {
        while (i < len && c->buf_len < 64u) c->buf[c->buf_len++] = data[i++];
        if (c->buf_len == 64u) {
            sha256_compress(c, c->buf);
            c->buf_len = 0;
        }
    }
    while (i + 64u <= len) {
        sha256_compress(c, data + i);
        i += 64u;
    }
    while (i < len) c->buf[c->buf_len++] = data[i++];
}

static void sha256_finish(sha256_ctx_t *c, uint8_t out[32]) {
    uint64_t bits = c->total_bits;
    uint8_t pad = 0x80u;
    sha256_update(c, &pad, 1u);
    uint8_t zero = 0u;
    while (c->buf_len != 56u) sha256_update(c, &zero, 1u);
    uint8_t len_be[8];
    for (int i = 0; i < 8; i++) len_be[i] = (uint8_t)((bits >> (56 - i * 8)) & 0xFFu);
    sha256_update(c, len_be, 8u);
    for (int i = 0; i < 8; i++) {
        out[i * 4 + 0] = (uint8_t)((c->h[i] >> 24) & 0xFFu);
        out[i * 4 + 1] = (uint8_t)((c->h[i] >> 16) & 0xFFu);
        out[i * 4 + 2] = (uint8_t)((c->h[i] >> 8) & 0xFFu);
        out[i * 4 + 3] = (uint8_t)(c->h[i] & 0xFFu);
    }
}

int qspi_sha256_range(uint32_t start, uint32_t len, uint8_t out_digest[32], void (*keepalive_cb)(void)) {
    if (!g_info.ready || len == 0u || !g_verify_sec) return 0;
    if (start >= g_info.flash_size || len > (g_info.flash_size - start)) return 0;
    sha256_ctx_t ctx;
    sha256_init(&ctx);

    for (uint32_t off = 0u; off < len; off += 4096u) {
        uint32_t n = len - off;
        if (n > 4096u) n = 4096u;
        if (!qspi_ro_read(start + off, g_verify_sec, n)) return 0;
        sha256_update(&ctx, g_verify_sec, n);
        if (keepalive_cb && ((off & 0x3FFFu) == 0u)) {
            keepalive_cb();
        }
    }
    sha256_finish(&ctx, out_digest);
    return 1;
}

int qspi_sha256_range_stable(uint32_t start, uint32_t len, uint8_t out_digest[32],
                             void (*keepalive_cb)(void),
                             uint32_t *diff_off, uint32_t *w1, uint32_t *w2) {
    if (!g_info.ready || len == 0u || !out_digest || !g_verify_sec || !g_pad_sec) return 0;
    if (start >= g_info.flash_size || len > (g_info.flash_size - start)) return 0;

    const rom_bootloader_tree_t *tree = rom_tree();
    if (tree && tree->flexspiNorDriver && tree->flexspiNorDriver->clear_cache) {
        tree->flexspiNorDriver->clear_cache(0u);
    }

    sha256_ctx_t ctx;
    sha256_init(&ctx);

    for (uint32_t off = 0u; off < len; ) {
        uint32_t n = len - off;
        if (n > 4096u) n = 4096u;
        int matched = 0;
        for (int attempt = 0; attempt < 32; attempt++) {
            /* Alternate READADDROPT across attempts (issue #3 AHB harden). */
            g_ahb_readaddropt = (uint8_t)(attempt & 1u);
            if (!qspi_ro_read(start + off, g_verify_sec, n)) return 0;
            /* Settle + flip READADDROPT + clear path before the second pass. */
            qspi_delay_cycles(60000u); /* ~100 us at 600 MHz */
            g_ahb_readaddropt = (uint8_t)((attempt & 1u) ^ 1u);
            if (!qspi_ro_read(start + off, g_pad_sec, n)) return 0;
            if (memcmp(g_verify_sec, g_pad_sec, n) == 0) {
                matched = 1;
                break;
            }
            /* Capture first mismatched word for QDBG. */
            if (diff_off || w1 || w2) {
                const uint32_t *a = (const uint32_t *)g_verify_sec;
                const uint32_t *b = (const uint32_t *)g_pad_sec;
                uint32_t words = (n + 3u) / 4u;
                for (uint32_t j = 0; j < words; j++) {
                    if (a[j] != b[j]) {
                        if (diff_off) *diff_off = start + off + j * 4u;
                        if (w1) *w1 = a[j];
                        if (w2) *w2 = b[j];
                        break;
                    }
                }
            }
            qspi_delay_cycles(600000u); /* 1 ms before next attempt */
        }
        if (!matched) return 0;
        sha256_update(&ctx, g_verify_sec, n);
        off += n;
        /* Keepalive every 4 KB so USB SOF / MIDI TX stay alive during long EF7018 hashes. */
        if (keepalive_cb) {
            keepalive_cb();
        }
    }
    sha256_finish(&ctx, out_digest);
    return 1;
}

int qspi_ro_sha256_all(uint8_t out_digest[32], void (*keepalive_cb)(void)) {
    if (!g_info.ready) return 0;
    return qspi_sha256_range(0u, g_info.flash_size, out_digest, keepalive_cb);
}

int qspi_ro_sha256_all_stable(uint8_t out_digest[32], void (*keepalive_cb)(void),
                              uint32_t *diff_off, uint32_t *w1, uint32_t *w2) {
    if (!g_info.ready) return 0;
    return qspi_sha256_range_stable(0u, g_info.flash_size, out_digest, keepalive_cb,
                                    diff_off, w1, w2);
}

uint32_t qspi_crc32(const uint8_t *data, uint32_t len) {
    return ~qspi_crc32_update(0xFFFFFFFFu, data, len);
}

uint32_t qspi_crc32_update(uint32_t state, const uint8_t *data, uint32_t len) {
    uint32_t crc = state;
    if (g_crc_lut) {
        for (uint32_t i = 0; i < len; i++) crc = (crc >> 8) ^ g_crc_lut[(crc ^ data[i]) & 0xFFu];
        return crc;
    }
    for (uint32_t i = 0; i < len; i++) {
        crc ^= (uint32_t)data[i];
        for (int b = 0; b < 8; b++) {
            uint32_t mask = (uint32_t)-(int32_t)(crc & 1u);
            crc = (crc >> 1) ^ (0xEDB88320u & mask);
        }
    }
    return crc;
}

