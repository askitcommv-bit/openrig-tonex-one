#ifndef TONEX_EXP_PEDAL_HW_H
#define TONEX_EXP_PEDAL_HW_H

#include <stdint.h>
#include "cold.h"

#ifdef TONEX_PEDAL_IK129
void exp_pedal_hw_init(void);
/* Non-blocking 100 Hz poll for EXT CONTROL jack (expression pedal or single/dual footswitch).
 * Returns 1 and writes *pos_out (0.0..1.0) on expression movement.
 * Writes external footswitch edge masks (bit 0 = Tip / Ext FS 1, bit 1 = Ring / Ext FS 2)
 * into *sw_press and *sw_rel when mode != EXT_JACK_EXP_PEDAL. */
COLD_TEXT int exp_pedal_hw_poll_ex(uint8_t mode, float *pos_out, uint8_t *sw_press, uint8_t *sw_rel);
#else
static inline void exp_pedal_hw_init(void) {}
static inline int  exp_pedal_hw_poll_ex(uint8_t mode, float *pos_out, uint8_t *sw_press, uint8_t *sw_rel) {
    (void)mode; (void)pos_out;
    if (sw_press) *sw_press = 0u;
    if (sw_rel)   *sw_rel   = 0u;
    return 0;
}
#endif

#endif /* TONEX_EXP_PEDAL_HW_H */
