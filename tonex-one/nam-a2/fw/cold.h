#ifndef TONEX_COLD_H
#define TONEX_COLD_H

#include <stdint.h>

/* Code / rodata that runs from SDRAM after SEMC is up (exp groundwork).
 * See docs/cold-code-design.md. VMA is 0x80000000. The host must not run the
 * stock DCD: that image rewrites PLL_USB1, PFD_480 and the AHB divider, which
 * makes Windows USB audio distorted. The host parks the blob at
 * COLD_STAGING_ADDR (unused until dsp_init) and sets COLD_PRELOAD_FLAG_ADDR.
 * sdram_init() brings SEMC up itself, copies the blob, then opens the MPU
 * window. Nothing in the window is called until cold_exec_ping(). */

/* OCRAM word the host sets, after every other SDP write. Not at the top of
 * OCRAM: the ROM's stack lives there and was wiping the flag before the jump. */
#define COLD_PRELOAD_FLAG_ADDR 0x2027C020u
/* Boot-only parking spot reclaiming OCRAM2 preset pools (0x20248000..0x2027BFFF).
 * Copied to SDRAM before preset_store_init() runs. Must stay below the preload flag.
 * Both ToneX One and TONEX Pedal (ik129) share 0x20248000 in v1.4.0+. */
#ifndef COLD_STAGING_ADDR
#define COLD_STAGING_ADDR      0x20248000u
#endif
/* Ends at the preload flag, which sits inside the pool: a longer blob would have its own word at
 * the flag overwritten by COLD_MAGIC, then zeroed (#32). Every host that RAM-boots checks this. */
#define COLD_STAGING_MAX       (COLD_PRELOAD_FLAG_ADDR - COLD_STAGING_ADDR)
/* QSPI Flash offset where Step 3 installs tonex_nam_a2.cold.bin (128 KB slot since v1.3.53, right
 * after the 12 KB default NAMB at 0x25000..0x27FFF, well below persisted presets at 0x100000).
 * On cold QSPI boot ("FLSH" at 0x2027FFE0), FlexSPI AHB is live at 0x60000000. */
#define COLD_FLASH_OFFSET      0x00028000u
#define COLD_FLASH_AHB_ADDR    (0x60000000u + COLD_FLASH_OFFSET)
#define COLD_FLASH_BOOT_FLAG   0x2027FFE0u
#define COLD_FLASH_BOOT_MAGIC  0x464C5348u /* "FLSH" stamped by boot_stub.c */

/* Not `.text*` / `.rodata*`: the OCRAM catch-all in link_fw.ld would grab those
 * before the SDRAM output section. long_call: a Thumb BL cannot reach SDRAM
 * from OCRAM. Callers that see this use movw/movt/blx. */
#if defined(__arm__)
#if defined(OPTIMIZE_COLD_FOR_SIZE)
#define COLD_TEXT   __attribute__((section(".coldtext"), noinline, long_call, optimize("Os")))
#else
#define COLD_TEXT   __attribute__((section(".coldtext"), noinline, long_call))
#endif
#define COLD_RODATA __attribute__((section(".coldrodata")))
#define COLD_CALL   __attribute__((long_call))
#else
#define COLD_TEXT
#define COLD_RODATA
#define COLD_CALL
#endif

/* Linker symbols. __cold_start / __cold_end are the SDRAM VMA. __cold_lma is
 * the OCRAM load address of the same bytes. */
extern uint32_t __cold_start;
extern uint32_t __cold_end;
extern uint32_t __cold_lma;

#define COLD_MAGIC 0x444C4F43u /* "COLD" little-endian */

/* 1 after the cold blob was copied and the MPU window is executable. */
int cold_code_ready(void);

/* Hot code carried in the cold blob after its SDRAM part and copied into free ITCM at boot (see
 * .ext_itcm in link_fw.ld): zero-wait like .itcm, but it costs no space in the full OCRAM boot
 * image. noinline keeps it from being inlined into an OCRAM caller. Before calling any of it,
 * check ext_itcm_ready(): without SDRAM, or with an old cold blob, the bytes are not there. */
#define EXT_ITCM       __attribute__((section(".extitcm"), noinline))
#define EXT_ITCM_RO    __attribute__((section(".extitcm.ro"))) /* its constant tables */
#define EXT_ITCM_MAGIC 0x58544349u /* "ICTX" little-endian, the first word of .ext_itcm */
/* The cold blob's flash slot (COLD_FLASH_OFFSET, 256 KB since v1.4.0, was 128 KB): the SDRAM part
 * and the ITCM part together must fit. Must match COLD_MAX_LEN in the app's flash_ops.rs.
 * A RAM boot parks the blob in COLD_STAGING_MAX (213,024 B up to COLD_PRELOAD_FLAG_ADDR). */
#define COLD_FLASH_MAX 0x40000u
extern uint32_t __ext_itcm_start;
extern uint32_t __ext_itcm_end;
extern uint32_t __ext_itcm_lma;
/* 1 after the ITCM part was copied and checked (set once in sdram_init; read per audio block,
 * so a plain flag rather than a call). */
extern int g_ext_itcm;
static inline int ext_itcm_ready(void) { return g_ext_itcm; }

/* Code carried at the end of the cold blob, after .ext_itcm, and copied into OCRAM2 (the boot-only
 * cold staging area) by sdram_init: the IR Reverb engine (conv_rev.c). Being last, it is the part a
 * RAM boot may leave out: the host parks only what fits in COLD_STAGING_MAX, and a blob cut short
 * there loads without it (ext_ocram_ready() stays 0). An installed firmware reads the whole blob from
 * its 256 KB flash slot. Code marked OCRAM_TEXT runs only once ext_ocram_ready(). */
#define EXT_OCRAM_MAGIC 0x4D41524Fu /* "ORAM" little-endian, the first word of .ext_ocram */
#define EXT_OCRAM_END   0x2027C000u /* the preload flag and the ROM stack sit above */
#if defined(__arm__)
#define OCRAM_TEXT __attribute__((section(".extocram"), noinline, long_call))
#else
#define OCRAM_TEXT COLD_TEXT
#endif
extern uint32_t __ext_ocram_start;
extern uint32_t __ext_ocram_end;
extern uint32_t __ext_ocram_lma;
extern int g_ext_ocram;
static inline int ext_ocram_ready(void) { return g_ext_ocram; }

/* Returns the PC inside the cold window. Proves the fetch came from SDRAM. */
uint32_t cold_ping_token(void);

/* Copy must have run and the symbol must sit in the cold window.
 * Returns 1 and writes the PC token after calling it, 0 if SDRAM or the
 * image is not ready, 2 if the symbol is outside the window (no call). */
int cold_exec_ping(uint32_t *token_out);

#endif /* TONEX_COLD_H */
