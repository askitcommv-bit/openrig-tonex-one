#ifndef QSPI_RO_H
#define QSPI_RO_H

#include <stdint.h>
#include "cold.h"

/* QSPI NOR Flash Driver for MIMXRT1061 (NXP Boot ROM FlexSPI NOR API).
 * Supports read-only backup/SHA-256 AND verified sector-level flash writes
 * (explicitly gated by host magic or confirmed OpenRig install magic "ORBG"). */

#define QSPI_OPENRIG_MAGIC_OFF 0x00002080u
#define QSPI_OPENRIG_MAGIC     0x4742524Fu /* "ORBG" */

#define QSPI_PERSIST_HDR_OFF   0x00100000u /* 4 KB global settings + MIDI map + pool CRC32 */
#define QSPI_PERSIST_POOL_OFF  0x00110000u /* 212 KB raw OCRAM2 SLOTS+CAP_POOL+IR_POOL snapshot */
#define QSPI_PERSIST_POOL_LEN  0x00034000u /* 0x20248000 .. 0x2027BFFF (52 x 4KB sectors) */

typedef struct {
    uint32_t rom_version;
    uint32_t flash_size;   /* Total flash size in bytes (e.g. 16 MB) */
    uint16_t page_size;    /* Typically 256 */
    uint8_t  jedec_mfg;
    uint8_t  jedec_type;
    uint8_t  jedec_cap;
    uint8_t  ready;        /* 1 if initialized and verified */
    uint8_t  openrig_installed; /* 1 if "ORBG" magic present at flash 0x2080 */
} qspi_ro_info_t;

/* Progressive QSPI read modes: Mode 0 is ROM's SFDP Quad config; Modes 1..3 are strictly
 * read-only 1-1-1 SPI modes that re-init FlexSPI in 1-pad mode and hold SD_B1_10 (/WP) and
 * SD_B1_11 (/HOLD|/RESET, shared with AK4619VN I2C) solidly HIGH so chips with QE=0 (e.g.
 * factory Winbond W25Q128JV-IM EF7018) or tight DQS/clock margins read bit-identically. */
#define QSPI_MODE_QUAD         0u /* ROM SFDP default (Quad 0xEB, 30 MHz) */
#define QSPI_MODE_1BIT_FAST    1u /* 1-1-1 Fast Read 0x0B/0x0C, DQS loopback, 30 MHz, SD_B1_10/11 HIGH */
#define QSPI_MODE_1BIT_STD_INT 2u /* 1-1-1 Std Read 0x03/0x13 (0 dummy), internal loopback, PODF=/8, SD_B1_10/11 HIGH */
#define QSPI_MODE_1BIT_STD_DQS 3u /* 1-1-1 Std Read 0x03/0x13 (0 dummy), DQS loopback, PODF=/8, SD_B1_10/11 HIGH */
#define QSPI_MODE_COUNT        4u

/* Initializes FlexSPI1 using NXP Boot ROM API. Automatically selects QSPI_MODE_1BIT_FAST if a
 * Winbond/GigaDevice flash reports SR2.QE == 0. Returns 1 on success, 0 on failure. */
COLD_CALL int qspi_ro_init(qspi_ro_info_t *out_info);

/* Reconfigures FlexSPI1 for one of QSPI_MODE_* (strictly read-only; never writes flash/SR).
 * Updates the active FCB returned by qspi_get_fcb_512(). Returns 1 on success, 0 on failure. */
COLD_CALL int qspi_ro_set_mode(uint8_t mode);
COLD_CALL uint8_t qspi_ro_get_mode(void);
/* Reclaims SD_B1_10/11 for FlexSPI after codec I2C borrowed them, without re-running api->init. */
COLD_CALL void qspi_ro_reclaim_pins(void);

/* Reads cached Winbond/GD status registers SR1 (0x05), SR2 (0x35), SR3 (0x15) captured at init. */
COLD_CALL void qspi_ro_get_sr(uint8_t out_sr[3]);

/* Fast 256 KB double-read stability check across 4 spread-out 64 KB slices (0, 1/4, 1/2, 3/4).
 * Returns 1 if both passes match byte-for-byte; 0 on first mismatch (recording offset & words). */
COLD_CALL int qspi_ro_quick_probe(uint32_t *diff_off, uint32_t *w1, uint32_t *w2);

/* Packs a 32-byte "QDBG" diagnostic payload for failed 0x41 double-read replies. */
COLD_CALL void qspi_ro_pack_diag(uint8_t out32[32], uint8_t fw_maj, uint8_t fw_min, uint8_t fw_pat,
                       uint8_t tried_mask, uint8_t fail_stage,
                       uint32_t diff_off, uint32_t w1, uint32_t w2);

/* Enters the boot ROM's USB serial downloader (SDP, 1FC9:0135) through the ROM API, whatever the
 * boot pins said at power-up. Does not return when the ROM takes over. */
COLD_CALL void rom_enter_serial_downloader(void);

/* Returns cached info (valid if info->ready == 1). */
COLD_CALL const qspi_ro_info_t *qspi_ro_get_info(void);

/* Returns pointer to the 512-byte NXP ROM-verified FlexSPI Configuration Block (FCB). */
COLD_CALL const uint8_t *qspi_get_fcb_512(void);

/* Returns 1 ONLY if OpenRig's "ORBG" boot guard magic is present at flash offset 0x2080. */
COLD_CALL int qspi_is_openrig_installed(void);

/* Reads `len` bytes from QSPI flash starting at `offset` into `dst`. Returns 1 on success. */
COLD_CALL int qspi_ro_read(uint32_t offset, uint8_t *dst, uint32_t len);

/* Verified 4 KB sector write with smart identical-sector skip (zero wear if unchanged!):
 *   Returns 2 if existing flash sector already matches (skipped),
 *           1 if erased + programmed + read-back verified bit-exact,
 *           0 on error. */
COLD_CALL int qspi_write_sector_verified(uint32_t offset, const uint8_t *data, uint32_t len);

/* Computes FIPS 180-4 SHA-256 over QSPI flash range `[start .. start + len)`. */
COLD_CALL int qspi_sha256_range(uint32_t start, uint32_t len, uint8_t out_digest[32], void (*keepalive_cb)(void));

/* Like qspi_sha256_range, but each 4 KB sector is double-read (with retries) before it is hashed.
 * Catches regions the 256 KB quick probe misses. On persistent mismatch, returns 0 and fills
 * diff_off / w1 / w2 when those pointers are non-NULL. */
COLD_CALL int qspi_sha256_range_stable(uint32_t start, uint32_t len, uint8_t out_digest[32],
                             void (*keepalive_cb)(void),
                             uint32_t *diff_off, uint32_t *w1, uint32_t *w2);

/* Computes FIPS 180-4 SHA-256 over the entire QSPI flash (`0..flash_size`). */
COLD_CALL int qspi_ro_sha256_all(uint8_t out_digest[32], void (*keepalive_cb)(void));

/* Full-chip SHA-256 using per-sector double-read (see qspi_sha256_range_stable). */
COLD_CALL int qspi_ro_sha256_all_stable(uint8_t out_digest[32], void (*keepalive_cb)(void),
                              uint32_t *diff_off, uint32_t *w1, uint32_t *w2);

/* Fast CRC32 (IEEE 802.3). */
COLD_CALL uint32_t qspi_crc32(const uint8_t *data, uint32_t len);
/* Running CRC32: start with 0xFFFFFFFF, feed pieces, finish with ~state (= qspi_crc32 of the whole). */
COLD_CALL uint32_t qspi_crc32_update(uint32_t state, const uint8_t *data, uint32_t len);

#endif
