#ifndef TONEX_TUNER_H
#define TONEX_TUNER_H

#include <stdint.h>

typedef struct {
    uint8_t active;      /* 1 when tuner mode is ON (mutes guitar output) */
    uint8_t locked;      /* 1 when a clear guitar pitch is detected */
    uint8_t midi_note;   /* 0..127 nearest chromatic MIDI note (E2=40, A2=45, D3=50, G3=55, B3=59, E4=64) */
    int8_t  cents;       /* -50 .. +50 cents offset from nearest semitone */
    float   freq_hz;     /* detected fundamental frequency in Hz */
} tuner_state_t;

void tuner_init(void);
void tuner_set_active(int on);

/* Feed 48 samples of trimmed guitar DI @ 48 kHz and run one lightweight background YIN slice (~5% CPU).
 * Zero CPU when tuner is inactive! */
void tuner_process_48(const float in_di[48]);

const tuner_state_t *tuner_state(void);

#endif /* TONEX_TUNER_H */
