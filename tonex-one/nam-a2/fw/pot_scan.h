#ifndef TONEX_POT_SCAN_H
#define TONEX_POT_SCAN_H

/* The knobs, read one after the other in the background. A conversion takes ~45 us: waiting for all four
 * in one go kept the audio waiting for 0.18 ms every 10 ms, more than half of what the DAC holds next to
 * a heavy preset. */

#include <stdint.h>

#define POT_COUNT      4u
#define POT_TIMEOUT    600000u /* cycles (1 ms): a converter that doesn't answer never stops the pedal's controls */

typedef struct {
    uint16_t raw[POT_COUNT];
    uint8_t  left; /* knobs still to read */
    uint32_t t0;   /* when the conversion now running began */
} pot_scan_t;

static inline uint8_t pot_scan_at(const pot_scan_t *s) { return (uint8_t)(POT_COUNT - s->left); }

static inline void pot_scan_begin(pot_scan_t *s, uint32_t now) {
    s->left = POT_COUNT;
    s->t0   = now;
}

/* The conversion of knob pot_scan_at() is over: `done` with its value, or it ran out of time and the knob
 * keeps the last one. Returns 1 when there is another knob to start. */
static inline int pot_scan_next(pot_scan_t *s, int done, uint16_t raw, uint32_t now) {
    if (done) s->raw[pot_scan_at(s)] = raw;
    s->t0 = now;
    return --s->left != 0u;
}

static inline int pot_scan_late(const pot_scan_t *s, uint32_t now) { return (uint32_t)(now - s->t0) >= POT_TIMEOUT; }

#endif /* TONEX_POT_SCAN_H */
