/* SDRAM probe (2026-12-05): is there a working SDRAM (the DCD maps 32 MB, 16 MB is fitted) on SEMC CS0 at 0x80000000, and how fast is it?
 *
 * Runs from DTCM under the boot ROM's serial downloader (SDP). The host first sends the stock boot DCD
 * (flash 0x1030) with SDP DCD_WRITE, which programs SEMC exactly as IK's own boot does; this probe
 * never writes SEMC, CCM or pin settings itself. Nothing is written to flash.
 *
 *  1. Records the SEMC / clock / cache registers as the DCD left them.
 *  2. Address lines: a marker at every power-of-two offset below SDRAM_SIZE must not alias the base.
 *  3. Byte lanes: byte and halfword writes must touch only their own bytes.
 *  4. March over SDRAM_SIZE: write f(addr), verify and write ~f(addr), verify ~f(addr).
 *  5. Timing (D-cache off, as in OpenRig firmware): sequential write / read, a looper-like 48-frame
 *     block, random single reads, all against OCRAM for reference; and instruction fetch from a
 *     16 KB NOP sled in SDRAM vs OCRAM (I-cache off, cold, warm).
 *  6. Re-enters the ROM serial downloader (no reset), so the host can read the results.
 *
 * Mode word: when the host writes "RST!" to MODE_ADDR and jumps here again, the probe does a system
 * reset instead, so the pedal boots its installed firmware.
 * WDOG1 is armed for 64 s as a hang guard; it also returns the pedal to its firmware if the host
 * never comes back. */
#include <stdint.h>
#include "../deps/imxrt.h"

#define RESULT_ADDR  0x20008000u
#define MODE_ADDR    0x20007F00u
#define MODE_RESET   0x21545352u /* "RST!" */
#define RESULT_MAGIC 0x4D415244u /* "DRAM" */

#define SDRAM_BASE   0x80000000u
#ifndef SDRAM_SIZE
#define SDRAM_SIZE   0x01000000u /* 16 MB fitted (2026-12-05: the DCD's 32 MB window mirrors at 16 MB) */
#endif
#define OCRAM_REF    0x20240000u /* 64 KB of OCRAM2 the ROM does not use (fw loads at 0x20220000) */
#define OCRAM_SLED   0x20250000u
#define SDRAM_SLED   (SDRAM_BASE + SDRAM_SIZE / 2u)
#define SLED_NOPS    8192u       /* 16 KB of 16-bit NOPs */

typedef struct {
    uint32_t magic;
    uint32_t stage;              /* last stage reached (1..6) */
    /* 1. registers */
    uint32_t semc_mcr, semc_sts0, semc_br0, semc_sdramcr0, semc_sdramcr1, semc_sdramcr2, semc_sdramcr3;
    uint32_t ccm_cbcdr, ccm_cbcmr, ccm_cacrr, pll_arm, pll_sys, pfd_528;
    uint32_t scb_ccr, mpu_ctrl, gpr17;
    uint32_t core_cycles_10ms;   /* DWT cycles over 10 ms of PIT (24 MHz) */
    /* 2. address lines */
    uint32_t alias_fail_mask;    /* bit k set: the marker at offset 1<<k was wrong or overwrote the base */
    uint32_t alias_base_after;
    /* 3. byte lanes */
    uint32_t lane_word_after;    /* expect 0xBBCCAA44 */
    /* 4. march */
    uint32_t march_errors;
    uint32_t march_first_addr, march_first_exp, march_first_got;
    uint32_t march_diff_bits;    /* OR of (expected ^ got) over all errors */
    uint32_t march_cycles;
    /* 5. timing, cycles */
    uint32_t sd_seq_wr_64k, sd_seq_rd_64k, oc_seq_wr_64k, oc_seq_rd_64k;
    uint32_t sd_block_x1000, oc_block_x1000; /* 1000 looper blocks: read 48 x int16, add, write back */
    uint32_t sd_rand_x4096, oc_rand_x4096;   /* 4096 dependent random 32-bit reads */
    uint32_t sd_sled_nocache, oc_sled_nocache;
    uint32_t sd_sled_cold, oc_sled_cold, sd_sled_warm, oc_sled_warm;
    uint32_t done;               /* 0x600DD00E when every stage finished */
} dram_res_t;

static volatile dram_res_t * const RES = (volatile dram_res_t *)RESULT_ADDR;

#define SEMC_REG(off) (*(volatile uint32_t *)(0x402F0000u + (off)))

static inline void dsb_isb(void) { __asm__ volatile("dsb 0xF\n isb 0xF" ::: "memory"); }

static void wdog_arm_64s(void) {
    if (WDOG2_WCR & WDOG_WCR_WDE) WDOG2_WCR &= ~WDOG_WCR_WDE;
    if (WDOG3_CS & (1u << 7)) {
        WDOG3_CNT = 0xD928C520u; WDOG3_TOVAL = 0xFFFFu;
        WDOG3_CS = (WDOG3_CS & ~(1u << 7)) | (1u << 5);
    }
    WDOG1_WCR = (127u << 8) | WDOG_WCR_WDE | WDOG_WCR_SRS | WDOG_WCR_WDA; /* (127 + 1) x 0.5 s */
    WDOG1_WSR = 0x5555u; WDOG1_WSR = 0xAAAAu;
}
static inline void kick(void) { WDOG1_WSR = 0x5555u; WDOG1_WSR = 0xAAAAu; }

static inline uint32_t cyc(void) { return ARM_DWT_CYCCNT; }

static void cycle_counter_on(void) {
    ARM_DEMCR |= (1u << 24);                         /* TRCENA */
    *(volatile uint32_t *)0xE0001FB0u = 0xC5ACCE55u; /* DWT lock access */
    ARM_DWT_CYCCNT = 0;
    ARM_DWT_CTRL |= 1u;
}

static uint32_t measure_core_10ms(void) {
    CCM_CCGR1 |= CCM_CCGR1_PIT(CCM_CCGR_ON);
    PIT_MCR = 0;
    PIT_TCTRL0 = 0; PIT_LDVAL0 = 240000u - 1u; PIT_TFLG0 = 1;
    uint32_t c0 = cyc();
    PIT_TCTRL0 = 1;
    while (!(PIT_TFLG0 & 1u)) {}
    uint32_t c1 = cyc();
    PIT_TCTRL0 = 0;
    return c1 - c0;
}

static inline uint32_t pat(uint32_t a) { return (a * 2654435761u) ^ 0x5A3CC3A5u; }

static void icache_invalidate(void) { dsb_isb(); SCB_CACHE_ICIALLU = 0; dsb_isb(); }
static void icache_set(int on) {
    icache_invalidate();
    if (on) SCB_CCR |= SCB_CCR_IC; else SCB_CCR &= ~SCB_CCR_IC;
    dsb_isb();
}

static void write_sled(uint32_t addr) {
    volatile uint16_t *p = (volatile uint16_t *)addr;
    for (uint32_t i = 0; i < SLED_NOPS; i++) p[i] = 0xBF00u; /* NOP */
    p[SLED_NOPS] = 0x4770u;                                 /* BX LR */
    dsb_isb();
}
static uint32_t run_sled(uint32_t addr) {
    void (*fn)(void) = (void (*)(void))(addr | 1u);
    dsb_isb();
    uint32_t c0 = cyc();
    fn();
    return cyc() - c0;
}

static uint32_t seq_write(uint32_t base) {
    volatile uint32_t *p = (volatile uint32_t *)base;
    uint32_t c0 = cyc();
    for (uint32_t i = 0; i < 16384u; i++) p[i] = i;
    dsb_isb();
    return cyc() - c0;
}
static uint32_t seq_read(uint32_t base, uint32_t *sink) {
    volatile uint32_t *p = (volatile uint32_t *)base;
    uint32_t s = 0, c0 = cyc();
    for (uint32_t i = 0; i < 16384u; i++) s += p[i];
    uint32_t c = cyc() - c0;
    *sink += s;
    return c;
}
/* A looper's per-block work: 48 mono int16 frames read (24 words), mixed with new input, written back. */
static uint32_t looper_blocks(uint32_t base, uint32_t span_words) {
    volatile uint32_t *p = (volatile uint32_t *)base;
    uint32_t pos = 0, c0 = cyc();
    for (uint32_t b = 0; b < 1000u; b++) {
        uint32_t tmp[24];
        for (uint32_t i = 0; i < 24u; i++) tmp[i] = p[pos + i];
        for (uint32_t i = 0; i < 24u; i++) p[pos + i] = tmp[i] + 0x00010001u;
        pos += 24u;
        if (pos + 24u > span_words) pos = 0;
    }
    dsb_isb();
    return cyc() - c0;
}
/* Dependent random reads: the next address comes from an LFSR mixed with the value just read. */
static uint32_t rand_reads(uint32_t base, uint32_t mask_words, uint32_t *sink) {
    volatile uint32_t *p = (volatile uint32_t *)base;
    uint32_t x = 0xACE1u, s = 0, c0 = cyc();
    for (uint32_t i = 0; i < 4096u; i++) {
        x = (x >> 1) ^ (-(x & 1u) & 0xB4BCD35Cu);
        s += p[(x ^ (s & 1u)) & mask_words];
    }
    uint32_t c = cyc() - c0;
    *sink += s;
    return c;
}

__attribute__((section(".text.startup"), noreturn))
void _start(void) {
    if (*(volatile uint32_t *)MODE_ADDR == MODE_RESET) {
        *(volatile uint32_t *)MODE_ADDR = 0;
        dsb_isb();
        SCB_AIRCR = 0x05FA0004u; /* SYSRESETREQ: boot the installed firmware */
        for (;;) {}
    }

    wdog_arm_64s();
    cycle_counter_on();
    for (uint32_t i = 0; i < sizeof(dram_res_t) / 4u; i++) ((volatile uint32_t *)RES)[i] = 0;
    RES->magic = RESULT_MAGIC;
    const uint32_t ccr0 = SCB_CCR;
    uint32_t sink = 0;

    /* 1. registers */
    RES->stage = 1;
    RES->semc_mcr = SEMC_REG(0x00); RES->semc_sts0 = SEMC_REG(0xC0); RES->semc_br0 = SEMC_REG(0x10);
    RES->semc_sdramcr0 = SEMC_REG(0x40); RES->semc_sdramcr1 = SEMC_REG(0x44);
    RES->semc_sdramcr2 = SEMC_REG(0x48); RES->semc_sdramcr3 = SEMC_REG(0x4C);
    RES->ccm_cbcdr = CCM_CBCDR; RES->ccm_cbcmr = CCM_CBCMR; RES->ccm_cacrr = CCM_CACRR;
    RES->pll_arm = CCM_ANALOG_PLL_ARM; RES->pll_sys = CCM_ANALOG_PLL_SYS; RES->pfd_528 = CCM_ANALOG_PFD_528;
    RES->scb_ccr = ccr0; RES->mpu_ctrl = SCB_MPU_CTRL; RES->gpr17 = IOMUXC_GPR_GPR17;
    RES->core_cycles_10ms = measure_core_10ms();
    /* Without a valid SDRAM window the accesses below would fault; stop here and report. */
    if ((RES->semc_br0 & 1u) == 0u || (RES->semc_br0 & 0xFFFFF000u) != SDRAM_BASE) goto out;

    /* 2. address lines */
    RES->stage = 2;
    {
        volatile uint32_t *b = (volatile uint32_t *)SDRAM_BASE;
        b[0] = 0xB0B0B0B0u;
        for (uint32_t k = 2; (1u << k) < SDRAM_SIZE; k++) *(volatile uint32_t *)(SDRAM_BASE + (1u << k)) = 0xA0000000u | k;
        dsb_isb();
        uint32_t fail = 0;
        for (uint32_t k = 2; (1u << k) < SDRAM_SIZE; k++)
            if (*(volatile uint32_t *)(SDRAM_BASE + (1u << k)) != (0xA0000000u | k)) fail |= 1u << k;
        RES->alias_base_after = b[0];
        if (b[0] != 0xB0B0B0B0u) fail |= 1u;
        RES->alias_fail_mask = fail;
    }

    /* 3. byte lanes */
    RES->stage = 3;
    {
        volatile uint32_t *w = (volatile uint32_t *)(SDRAM_BASE + 0x00100000u);
        *w = 0x11223344u;
        *((volatile uint8_t *)w + 1) = 0xAAu;
        *((volatile uint16_t *)w + 1) = 0xBBCCu;
        dsb_isb();
        RES->lane_word_after = *w;
    }

    /* 4. march over SDRAM_SIZE */
    RES->stage = 4;
    {
        uint32_t c0 = cyc(), errs = 0, diff = 0;
        volatile uint32_t *p = (volatile uint32_t *)SDRAM_BASE;
        const uint32_t n = SDRAM_SIZE / 4u;
        for (uint32_t i = 0; i < n; i++) { p[i] = pat(i); if ((i & 0x3FFFu) == 0) kick(); }
        dsb_isb();
        for (uint32_t i = 0; i < n; i++) {
            uint32_t e = pat(i), g = p[i];
            if (g != e) {
                if (errs == 0) { RES->march_first_addr = SDRAM_BASE + i * 4u; RES->march_first_exp = e; RES->march_first_got = g; }
                errs++; diff |= e ^ g;
            }
            p[i] = ~e;
            if ((i & 0x3FFFu) == 0) kick();
        }
        dsb_isb();
        for (uint32_t i = 0; i < n; i++) {
            uint32_t e = ~pat(i), g = p[i];
            if (g != e) {
                if (errs == 0) { RES->march_first_addr = SDRAM_BASE + i * 4u; RES->march_first_exp = e; RES->march_first_got = g; }
                errs++; diff |= e ^ g;
            }
            if ((i & 0x3FFFu) == 0) kick();
        }
        RES->march_errors = errs;
        RES->march_diff_bits = diff;
        RES->march_cycles = cyc() - c0;
    }
    kick();

    /* 5. timing, D-cache stays off */
    RES->stage = 5;
    icache_set(1); /* the probe's own loops run from DTCM either way; I-cache only matters for the sleds */
    RES->sd_seq_wr_64k = seq_write(SDRAM_BASE + 0x00200000u);
    RES->oc_seq_wr_64k = seq_write(OCRAM_REF);
    RES->sd_seq_rd_64k = seq_read(SDRAM_BASE + 0x00200000u, &sink);
    RES->oc_seq_rd_64k = seq_read(OCRAM_REF, &sink);
    RES->sd_block_x1000 = looper_blocks(SDRAM_BASE + 0x00300000u, 0x00100000u / 4u);
    RES->oc_block_x1000 = looper_blocks(OCRAM_REF, 0x10000u / 4u);
    RES->sd_rand_x4096 = rand_reads(SDRAM_BASE, SDRAM_SIZE / 4u - 1u, &sink);
    RES->oc_rand_x4096 = rand_reads(OCRAM_REF, 0x10000u / 4u - 1u, &sink);
    kick();

    write_sled(SDRAM_SLED);
    write_sled(OCRAM_SLED);
    icache_set(0);
    RES->sd_sled_nocache = run_sled(SDRAM_SLED);
    RES->oc_sled_nocache = run_sled(OCRAM_SLED);
    icache_set(1);
    RES->sd_sled_cold = run_sled(SDRAM_SLED);
    RES->sd_sled_warm = run_sled(SDRAM_SLED);
    icache_invalidate();
    RES->oc_sled_cold = run_sled(OCRAM_SLED);
    RES->oc_sled_warm = run_sled(OCRAM_SLED);
    kick();

    RES->done = 0x600DD00Eu ^ (sink & 0u);

out:
    RES->stage = 6;
    icache_set((ccr0 & SCB_CCR_IC) ? 1 : 0);
    kick();
    {
        const uint32_t *tree = *(const uint32_t *const *)0x0020001Cu;
        void (*run_bootloader)(void *) = (void (*)(void *))tree[2];
        static uint32_t arg;
        arg = 0xEB110000u; /* tag 0xEB, serial downloader, USB */
        run_bootloader(&arg);
    }
    for (;;) {}
}
