/* QSPI NOR Flash Driver for MIMXRT1061 (NXP Boot ROM FlexSPI NOR API @ 0x0020_001C).
 *
 * - Read-only backup + double-pass SHA-256 verification.
 * - Verified 4 KB sector erase/program with smart identical-sector skip & bit-exact read-back verify.
 * - Clean-room: treats flash contents as opaque bytes; never inspects stock firmware.
 */

#include "qspi_ro.h"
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

static rom_flexspi_nor_cfg_t g_nor_cfg __attribute__((aligned(4)));
static qspi_ro_info_t        g_info;
static uint8_t               g_safe_1bit = 0u;
static uint8_t               g_verify_sec[4096] __attribute__((aligned(4)));
static uint8_t               g_pad_sec[4096]    __attribute__((aligned(4)));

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

int qspi_ro_init(qspi_ro_info_t *out_info) {
    const rom_bootloader_tree_t *tree = rom_tree();
    if (!tree || !tree->flexspiNorDriver) return 0;
    const rom_flexspi_nor_api_t *api = tree->flexspiNorDriver;

    g_safe_1bit = 0u;
    uint32_t saved_pit_bits = CCM_CSCMR1 & 0x7Fu;

    static const uint32_t OPTS[2] = {
        0xC0000001u, /* Tag=0xC, Quad/SFDP, 30 MHz */
        0xC0000000u, /* Tag=0xC, Default Serial NOR, 30 MHz */
    };
    int ok = 0;
    for (int i = 0; i < 2; i++) {
        memset(&g_nor_cfg, 0, sizeof(g_nor_cfg));
        rom_serial_nor_opt_t opt = { OPTS[i], 0u };
        if (api->get_config(0u, &g_nor_cfg, &opt) == 0) {
            if (api->init(0u, &g_nor_cfg) == 0) {
                ok = 1;
                break;
            }
        }
    }

    CCM_CSCMR1 = (CCM_CSCMR1 & ~0x7Fu) | saved_pit_bits;
    if (!ok) return 0;

    uint32_t sz = g_nor_cfg.words[20];  /* memConfig.sflashA1Size at offset 0x050 */
    uint32_t pg = g_nor_cfg.words[112]; /* pageSize at offset 0x1C0 */
    if (pg == 0u || pg > 4096u) pg = 256u;

    uint8_t jedec[3] = { 0, 0, 0 };
    read_jedec_id_via_rom(api, jedec);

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

int qspi_ro_enable_safe_1bit(void) {
    if (!g_info.ready) return 0;
    const rom_bootloader_tree_t *tree = rom_tree();
    if (!tree || !tree->flexspiNorDriver) return 0;
    const rom_flexspi_nor_api_t *api = tree->flexspiNorDriver;

    /* Universal 1-1-1 Fast Read (0x0B 24-bit addr, or 0x0C 32-bit addr if >16 MB), 8 dummy cycles.
     * Uses DATA0/DATA1 only: never toggles DATA2/DATA3 (SD_B1_10/11, shared with AK4619VN I2C). */
    uint8_t cmd       = (g_info.flash_size > (16u * 1024u * 1024u)) ? 0x0Cu : 0x0Bu;
    uint8_t addr_bits = (g_info.flash_size > (16u * 1024u * 1024u)) ? 32u   : 24u;
    uint32_t lut[4] = {
        LUT_PAIR(LUT_CMD_SDR,   LUT_PAD1, cmd, LUT_RADDR_SDR, LUT_PAD1, addr_bits),
        LUT_PAIR(LUT_DUMMY_SDR, LUT_PAD1, 8u,  LUT_READ_SDR,  LUT_PAD1, 4u),
        LUT_PAIR(LUT_STOP,      LUT_PAD1, 0u,  LUT_STOP,      LUT_PAD1, 0u),
        0u
    };
    __asm__ volatile("cpsid i" ::: "memory");
    int32_t rc = api->update_lut(0u, 15u, lut, 1u);
    __asm__ volatile("cpsie i" ::: "memory");
    if (rc != 0) return 0;
    g_safe_1bit = 1u;
    return 1;
}

int qspi_ro_is_safe_1bit(void) {
    return (int)g_safe_1bit;
}

int qspi_ro_read(uint32_t offset, uint8_t *dst, uint32_t len) {
    if (!g_info.ready || !dst || len == 0u) return 0;
    if (offset >= g_info.flash_size || len > (g_info.flash_size - offset)) return 0;
    const rom_bootloader_tree_t *tree = rom_tree();
    if (!tree || !tree->flexspiNorDriver) return 0;
    const rom_flexspi_nor_api_t *api = tree->flexspiNorDriver;

    /* Read in 128-byte aligned blocks (fits inside FlexSPI's 128-byte RX FIFO) with IRQs masked
     * per burst so SAI1 audio ISR cannot preempt inside NXP ROM's FlexSPI IP read sequence. */
    uint32_t tmp[32]; /* 128 bytes */
    uint32_t done = 0u;
    while (done < len) {
        uint32_t chunk = len - done;
        if (chunk > sizeof(tmp)) chunk = sizeof(tmp);
        uint32_t aligned_len = (chunk + 3u) & ~3u;
        int32_t rc;
        if (g_safe_1bit) {
            rom_flexspi_xfer_t xf;
            memset(&xf, 0, sizeof(xf));
            xf.operation   = 3u; /* kFlexSpiOperation_Read */
            xf.baseAddress = offset + done;
            xf.seqId       = 15u;
            xf.seqNum      = 1u;
            xf.rxBuffer    = tmp;
            xf.rxSize      = aligned_len;
            __asm__ volatile("cpsid i" ::: "memory");
            rc = api->xfer(0u, &xf);
            __asm__ volatile("cpsie i" ::: "memory");
        } else {
            __asm__ volatile("cpsid i" ::: "memory");
            rc = api->read(0u, &g_nor_cfg, tmp, offset + done, aligned_len);
            __asm__ volatile("cpsie i" ::: "memory");
        }
        if (rc != 0) {
            return 0;
        }
        memcpy(dst + done, tmp, chunk);
        done += chunk;
    }
    return 1;
}

int qspi_write_sector_verified(uint32_t offset, const uint8_t *data, uint32_t len) {
    if (!g_info.ready || !data || len == 0u || len > 4096u) return 0;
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

    /* Erase 4 KB sector with IRQs masked so SAI1 audio ISR cannot stall FlexSPI command */
    __asm__ volatile("cpsid i" ::: "memory");
    int32_t rc = api->erase(0u, &g_nor_cfg, offset, 4096u);
    __asm__ volatile("cpsie i" ::: "memory");
    if (rc != 0) return 0;

    /* Program 16 x 256-byte pages */
    for (uint32_t p = 0u; p < 4096u; p += 256u) {
        /* Skip all-0xFF pages (already erased!) for speed & flash longevity */
        const uint32_t *pw = (const uint32_t *)(g_pad_sec + p);
        int all_ff = 1;
        for (int i = 0; i < 64; i++) {
            if (pw[i] != 0xFFFFFFFFu) { all_ff = 0; break; }
        }
        if (all_ff) continue;

        __asm__ volatile("cpsid i" ::: "memory");
        rc = api->program(0u, &g_nor_cfg, offset + p, pw);
        __asm__ volatile("cpsie i" ::: "memory");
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
    if (!g_info.ready || len == 0u) return 0;
    if (start >= g_info.flash_size || len > (g_info.flash_size - start)) return 0;
    sha256_ctx_t ctx;
    sha256_init(&ctx);

    uint8_t page[1024];
    for (uint32_t off = 0u; off < len; off += sizeof(page)) {
        uint32_t n = len - off;
        if (n > sizeof(page)) n = sizeof(page);
        if (!qspi_ro_read(start + off, page, n)) return 0;
        sha256_update(&ctx, page, n);
        if (keepalive_cb && ((off & 0x3FFFu) == 0u)) {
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

uint32_t qspi_crc32(const uint8_t *data, uint32_t len) {
    return ~qspi_crc32_update(0xFFFFFFFFu, data, len);
}

uint32_t qspi_crc32_update(uint32_t state, const uint8_t *data, uint32_t len) {
    uint32_t crc = state;
    for (uint32_t i = 0; i < len; i++) {
        crc ^= (uint32_t)data[i];
        for (int b = 0; b < 8; b++) {
            uint32_t mask = (uint32_t)-(int32_t)(crc & 1u);
            crc = (crc >> 1) ^ (0xEDB88320u & mask);
        }
    }
    return crc;
}
