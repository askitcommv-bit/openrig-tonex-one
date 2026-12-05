#ifndef QSPI_RO_H
#define QSPI_RO_H

#include <stdint.h>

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

/* Initializes FlexSPI1 using NXP Boot ROM API. Returns 1 on success, 0 on failure. */
int qspi_ro_init(qspi_ro_info_t *out_info);

/* Switches qspi_ro_read() to single-line SPI Fast Read (1-1-1, 0x0B/0x0C on DATA0/DATA1 only),
 * avoiding DATA2/DATA3 (SD_B1_10/11, shared with AK4619VN I2C) and Quad-mode quirks.
 * Returns 1 on success, 0 on failure. Reset to Quad mode on the next qspi_ro_init(). */
int qspi_ro_enable_safe_1bit(void);
int qspi_ro_is_safe_1bit(void);

/* Enters the boot ROM's USB serial downloader (SDP, 1FC9:0135) through the ROM API, whatever the
 * boot pins said at power-up. Does not return when the ROM takes over. */
void rom_enter_serial_downloader(void);

/* Returns cached info (valid if info->ready == 1). */
const qspi_ro_info_t *qspi_ro_get_info(void);

/* Returns pointer to the 512-byte NXP ROM-verified FlexSPI Configuration Block (FCB). */
const uint8_t *qspi_get_fcb_512(void);

/* Returns 1 ONLY if OpenRig's "ORBG" boot guard magic is present at flash offset 0x2080. */
int qspi_is_openrig_installed(void);

/* Reads `len` bytes from QSPI flash starting at `offset` into `dst`. Returns 1 on success. */
int qspi_ro_read(uint32_t offset, uint8_t *dst, uint32_t len);

/* Verified 4 KB sector write with smart identical-sector skip (zero wear if unchanged!):
 *   Returns 2 if existing flash sector already matches (skipped),
 *           1 if erased + programmed + read-back verified bit-exact,
 *           0 on error. */
int qspi_write_sector_verified(uint32_t offset, const uint8_t *data, uint32_t len);

/* Computes FIPS 180-4 SHA-256 over QSPI flash range `[start .. start + len)`. */
int qspi_sha256_range(uint32_t start, uint32_t len, uint8_t out_digest[32], void (*keepalive_cb)(void));

/* Computes FIPS 180-4 SHA-256 over the entire QSPI flash (`0..flash_size`). */
int qspi_ro_sha256_all(uint8_t out_digest[32], void (*keepalive_cb)(void));

/* Fast CRC32 (IEEE 802.3). */
uint32_t qspi_crc32(const uint8_t *data, uint32_t len);
/* Running CRC32: start with 0xFFFFFFFF, feed pieces, finish with ~state (= qspi_crc32 of the whole). */
uint32_t qspi_crc32_update(uint32_t state, const uint8_t *data, uint32_t len);

#endif
