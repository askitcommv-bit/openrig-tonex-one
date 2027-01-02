#ifndef TONEX_SDRAM_H
#define TONEX_SDRAM_H

#include <stddef.h>
#include <stdint.h>
#include "cold.h"

/* ToneX One external SDRAM on SEMC CS0. Verified 2026-12-05: 16 MB fitted at
 * 0x80000000 (stock DCD maps a 32 MB window that mirrors). See docs/looper-design.md. */

#define SDRAM_BASE      0x80000000u
#if defined(TONEX_PEDAL_IK129) || defined(TONEX_ONE_PLUS)
#define SDRAM_SIZE      0x02000000u /* 32 MB on TONEX Pedal (ik129) and TONEX ONE+ (W9825G6KH-5) */
#else
#define SDRAM_SIZE      0x01000000u /* 16 MB */
#endif
#define SDRAM_COLD_RESERVE 0x40000u  /* first 256 KB (v1.4.0, was 128 KB): .text.cold window (see link_fw.ld) */

/* Bring up SEMC + pins (stock DCD values, BR0 forced to 16 MB), run a short
 * pattern check. Returns 1 on success, 0 if the chip fails — caller must not
 * use SDRAM features when this returns 0. Safe to call once after clocks + IO. */
int sdram_init(void);

/* Clean, invalidate, and disable L1 D-cache + MPU before jumping to ROM or resetting. */
void sdram_dcache_disable(void);

/* 1 after a successful sdram_init(), else 0. */
int sdram_ok(void);

/* 1 if physical external SDRAM passed the 32 MB non-aliasing check (0x100000 vs 0x1100000),
 * 0 on 16 MB hardware or failed SDRAM init. Distinguishes 32 MB TONEX ONE+ from 16 MB ToneX One. */
int sdram_is_32mb(void);

/* Bump allocator over the SDRAM pool. Aligns to 32 bytes. Returns NULL if the
 * pool is down or the request does not fit. Not thread-safe; call from boot /
 * non-ISR setup only for now. */
void *sdram_alloc(size_t bytes);

/* Bytes still free in the bump pool (0 if !sdram_ok()). */
size_t sdram_bytes_free(void);

/* Host-triggered check used by the experimental SysEx probe. Walks `nbytes`
 * (clamped, word-aligned) at `offset` from SDRAM_BASE with a write/~write
 * march. Returns the number of word mismatches (0 = pass). Returns UINT32_MAX
 * if SDRAM is down or the range is out of bounds. Does not touch the bump
 * pointer. */
COLD_CALL uint32_t sdram_march(uint32_t offset, uint32_t nbytes);

#ifdef TONEX_ONE_PLUS_BLE_CENTRAL
/* Boot-only OCRAM2 staging window (below 0x20220000 IVT, above 0x20207FFF ROM scratch) for
 * RAM-only CYW20706A2 dual-role BLE firmware (.hcd). Copied to SDRAM inside sdram_init() before
 * dsp_init() claims FXRAM at 0x20200000. */
#define CYBT_HCD_STAGING_ADDR   0x20208000u
#define CYBT_HCD_STAGING_MAX    0x18000u
#define CYBT_HCD_MAGIC          0x48434442u /* "BDCH" little-endian */
/* QSPI Flash slot for cold-boot RAM-only CYW20706A2 .hcd (96 KB right after 256 KB .cold.bin at
 * 0x028000..0x067FFF, well below persisted storage at 0x100000 / 0x200000). */
#define CYBT_HCD_FLASH_OFFSET   0x00068000u
#define CYBT_HCD_FLASH_AHB_ADDR (0x60000000u + CYBT_HCD_FLASH_OFFSET)

COLD_CALL const uint8_t *sdram_cybt_hcd(uint32_t *len_out, uint32_t *crc_out);
#endif

#endif /* TONEX_SDRAM_H */
