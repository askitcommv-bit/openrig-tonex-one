/* What the DSP modules call outside themselves on the pedal. */
#include <stdlib.h>
#include <string.h>
int sdram_ok(void) { return 1; }
void *sdram_alloc(size_t n) { return calloc(1, n); }
int g_ext_itcm = 1; /* the cold blob's ITCM part is in place */
void feedback_reset_slot(int slot_idx) { (void)slot_idx; } /* feedback.c is not in the reference */
