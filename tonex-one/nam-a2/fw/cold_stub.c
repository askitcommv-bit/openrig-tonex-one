#include "cold.h"
#include <stdint.h>

/* Minimal cold resident. The returned PC must lie in the SDRAM window. */

COLD_TEXT uint32_t cold_ping_token(void) {
    uint32_t pc;
    __asm__ volatile("mov %0, pc" : "=r"(pc));
    return pc;
}
