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
/* Boot-only parking spot inside the capture pool. Copied to SDRAM before
 * dsp_init fills that pool. Must stay below the NAM blob at 0x2027D000. */
#define COLD_STAGING_ADDR      0x20260000u
#define COLD_STAGING_MAX       (0x2027D000u - COLD_STAGING_ADDR)
/* QSPI Flash offset where Step 3 installs tonex_nam_a2.cold.bin (64 KB slot right after
 * the 12 KB default NAMB at 0x25000..0x27FFF, well below persisted presets at 0x100000).
 * On cold QSPI boot ("FLSH" at 0x2027FFE0), FlexSPI AHB is live at 0x60000000. */
#define COLD_FLASH_OFFSET      0x00028000u
#define COLD_FLASH_AHB_ADDR    (0x60000000u + COLD_FLASH_OFFSET)
#define COLD_FLASH_BOOT_FLAG   0x2027FFE0u
#define COLD_FLASH_BOOT_MAGIC  0x464C5348u /* "FLSH" stamped by boot_stub.c */

/* Not `.text*` / `.rodata*`: the OCRAM catch-all in link_fw.ld would grab those
 * before the SDRAM output section. long_call: a Thumb BL cannot reach SDRAM
 * from OCRAM. Callers that see this use movw/movt/blx. */
#define COLD_TEXT   __attribute__((section(".coldtext"), noinline, long_call))
#define COLD_RODATA __attribute__((section(".coldrodata")))
#define COLD_CALL   __attribute__((long_call))

/* Linker symbols. __cold_start / __cold_end are the SDRAM VMA. __cold_lma is
 * the OCRAM load address of the same bytes. */
extern uint32_t __cold_start;
extern uint32_t __cold_end;
extern uint32_t __cold_lma;

#define COLD_MAGIC 0x444C4F43u /* "COLD" little-endian */

/* 1 after the cold blob was copied and the MPU window is executable. */
int cold_code_ready(void);

/* Returns the PC inside the cold window. Proves the fetch came from SDRAM. */
uint32_t cold_ping_token(void);

/* Copy must have run and the symbol must sit in the cold window.
 * Returns 1 and writes the PC token after calling it, 0 if SDRAM or the
 * image is not ready, 2 if the symbol is outside the window (no call). */
int cold_exec_ping(uint32_t *token_out);

#endif /* TONEX_COLD_H */
