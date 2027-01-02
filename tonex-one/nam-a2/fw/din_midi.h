#ifndef TONEX_DIN_MIDI_H
#define TONEX_DIN_MIDI_H

#include <stdint.h>

typedef void (*din_midi_cb_t)(uint8_t cin, uint8_t b0, uint8_t b1, uint8_t b2);

typedef struct {
    uint8_t status;
    uint8_t d0;
    uint8_t need;
    uint8_t in_sysex;
} din_midi_parser_t;

static inline void din_midi_reset(din_midi_parser_t *p) {
    p->status = 0u;
    p->d0 = 0u;
    p->need = 0u;
    p->in_sysex = 0u;
}

static inline void din_midi_feed_byte(din_midi_parser_t *p, uint8_t b, din_midi_cb_t cb) {
    if (b >= 0xF8u) {
        if ((b == 0xF8u || b == 0xFAu || b == 0xFBu || b == 0xFCu) && cb) {
            cb(0x0Fu, b, 0u, 0u);
        }
        return;
    }
    if (b == 0xF0u) {
        p->in_sysex = 1u;
        p->status = 0u;
        p->need = 0u;
        return;
    }
    if (b == 0xF7u) {
        p->in_sysex = 0u;
        p->status = 0u;
        p->need = 0u;
        return;
    }
    if (b & 0x80u) {
        p->in_sysex = 0u;
        if (b >= 0xF1u) {
            p->status = 0u;
            p->need = 0u;
            return;
        }
        p->status = b;
        uint8_t hi = b & 0xF0u;
        p->need = (hi == 0xC0u || hi == 0xD0u) ? 1u : 2u;
        return;
    }
    if (p->in_sysex || !p->status || !p->need) {
        return;
    }
    uint8_t cin = (uint8_t)(p->status >> 4);
    if (p->need == 1u) {
        if (cb) cb(cin, p->status, b, 0u);
    } else if (p->need == 2u) {
        p->d0 = b;
        p->need = 3u;
    } else {
        p->need = 2u;
        if (cb) cb(cin, p->status, p->d0, b);
    }
}

#endif /* TONEX_DIN_MIDI_H */
