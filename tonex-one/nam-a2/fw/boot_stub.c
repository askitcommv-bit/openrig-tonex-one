/* OpenRig for ToneX One — Official NXP XIP Vector Table + ARM Thumb RAM-Copy Boot Stub.
 *
 * Placed at QSPI Flash offset 0x0000_2000 (AHB 0x6000_2000, IVT.entry = 0x6000_2000).
 *   0x6000_2000: initial MSP (0x2001_FF00 — valid on all default i.MX RT106x FlexRAM configs)
 *   0x6000_2004: Reset_Handler (0x6000_2009 — Thumb entry of boot_stub_entry)
 *   0x6000_2008: boot_stub_entry (copies OpenRig FW -> 0x2022_0040 & NAMB -> 0x2027_D000,
 *                invalidates I-Cache, and branches to _start @ 0x2022_0041)
 *   0x6000_2080: boot_meta_t ("ORBG" magic + lengths/addresses)
 */

#include <stdint.h>

void boot_stub_entry(void);

__attribute__((section(".vectors"), used))
const uint32_t g_boot_vectors[2] = {
    0x2001FF00u,             /* Initial MSP (safe in default DTCM before _start sets 384KB DTCM) */
    0x60002009u,             /* Reset_Handler = 0x6000_2008 | 1 (Thumb) */
};

__attribute__((section(".text.boot_stub"), naked, noreturn))
void boot_stub_entry(void) {
    __asm__ volatile(
        "cpsid i                 \n"
        "ldr r7, =0x60002080     \n" /* r7 = &boot_meta_t */
        /* Copy OpenRig firmware: fw_src -> fw_dst, fw_len bytes */
        "ldr r0, [r7, #4]        \n"
        "ldr r1, [r7, #8]        \n"
        "ldr r2, [r7, #12]       \n"
        "1:                      \n"
        "cmp r2, #0              \n"
        "beq 2f                  \n"
        "ldr r3, [r0], #4        \n"
        "str r3, [r1], #4        \n"
        "subs r2, r2, #4         \n"
        "bgt 1b                  \n"
        /* Copy default a2lite.namb: namb_src -> namb_dst, namb_len bytes */
        "2:                      \n"
        "ldr r0, [r7, #16]       \n"
        "ldr r1, [r7, #20]       \n"
        "ldr r2, [r7, #24]       \n"
        "3:                      \n"
        "cmp r2, #0              \n"
        "beq 4f                  \n"
        "ldr r3, [r0], #4        \n"
        "str r3, [r1], #4        \n"
        "subs r2, r2, #4         \n"
        "bgt 3b                  \n"
        /* Stamp cold-flash-boot flag ("FLSH") at OCRAM 0x2027FFE0 so fw_main() knows FlexSPI AHB is live */
        "4:                      \n"
        "ldr r0, =0x2027FFE0     \n"
        "ldr r1, =0x464C5348     \n"
        "str r1, [r0]            \n"
        /* Invalidate I-Cache (SCB_ICIALLU @ 0xE000EF50) + barriers + jump to _start */
        "dsb                     \n"
        "ldr r0, =0xE000EF50     \n"
        "movs r1, #0             \n"
        "str r1, [r0]            \n"
        "dsb                     \n"
        "isb                     \n"
        "ldr r0, [r7, #28]       \n" /* entry = 0x2022_0041 */
        "bx  r0                  \n"
    );
}
