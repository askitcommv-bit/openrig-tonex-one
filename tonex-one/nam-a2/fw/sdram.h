#ifndef TONEX_SDRAM_H
#define TONEX_SDRAM_H

#include <stddef.h>
#include <stdint.h>

/* ToneX One external SDRAM on SEMC CS0. Verified 2026-12-05: 16 MB fitted at
 * 0x80000000 (stock DCD maps a 32 MB window that mirrors). See docs/looper-design.md. */

#define SDRAM_BASE      0x80000000u
#define SDRAM_SIZE      0x01000000u /* 16 MB */
#define SDRAM_COLD_RESERVE 0x20000u  /* first 128 KB (v1.3.55, was 64 KB): .text.cold window (see link_fw.ld) */

/* Bring up SEMC + pins (stock DCD values, BR0 forced to 16 MB), run a short
 * pattern check. Returns 1 on success, 0 if the chip fails — caller must not
 * use SDRAM features when this returns 0. Safe to call once after clocks + IO. */
int sdram_init(void);

/* 1 after a successful sdram_init(), else 0. */
int sdram_ok(void);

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
uint32_t sdram_march(uint32_t offset, uint32_t nbytes);

#endif /* TONEX_SDRAM_H */
