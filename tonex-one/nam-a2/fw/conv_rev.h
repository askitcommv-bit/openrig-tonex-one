/* IR Reverb (FXCAT_EXT sub-model FXEXT_CONV_REVERB, model byte FX_MODEL_IR_REVERB): convolution with a
 * user impulse response, RAM only.
 *
 * Non-uniform partitioned convolution (Gardner): level 0 uses one DSP block per partition and runs
 * every block (zero latency); levels 1..4 use partitions 4, 16, 64 and 256 blocks long, each starting
 * at twice its partition length into the IR, so each has a whole partition of time to finish. Their
 * FFT / multiply-accumulate / inverse-FFT work is spread evenly over the blocks of that window, so
 * no block carries a long FFT. Mono input (L+R)/2, stereo IR (a mono IR plays on both sides).
 * When the block size is chosen at run time (DSP_RUNTIME_AUDIO_MODE), the partitions keep the 12-frame
 * layout in either audio mode, level 0 is skipped (CR_FIRST 1 unless set: 4 ms more wet delay at 24 kHz)
 * and a mode switch restarts the engine.
 *
 * By default the convolution runs at 24 kHz (input decimated by 2, wet output interpolated back; flat
 * to 9.3 kHz, -6 dB at 10.5 kHz); the wet path is 2 ms late. Build with -DCR_D=3 for 16 kHz (flat to
 * 5.5 kHz, about two thirds of the work) or -DCR_D=1 for the full 48 kHz band (the TONEX Pedal: its code
 * and FFT buffers run from OCRAM2 and eDMA feeds the multiply-accumulate). Levels 2..4 run in the main
 * loop's idle time (conv_rev_bg_step). IRs arrive at 48 kHz and are decimated on the pedal when CR_D > 1.
 * Built with -DCR_FIRST=2 (the TONEX Pedal), levels 0
 * and 1 are skipped and the wet path starts 16 ms late, which also becomes the minimum pre-delay: those
 * small per-block partitions cost more than the whole tail. A tail job that idle time can't finish in
 * time is caught up by the audio blocks, from its last measured cost.
 *
 * The IR arrives over SysEx (0x0F, main.c), is staged in SDRAM, and its partition spectra are built
 * in background slices (dsp_background_step) so audio never stalls. Nothing is saved to flash: the
 * IR is gone after a power cycle.
 *
 * The engine's code rides at the end of the cold blob (cold.h OCRAM_TEXT), past what a RAM boot's
 * staging holds: it runs once the firmware is installed (conv_rev_loaded()).
 *
 * Knobs: p0 Pre-delay 0..250 ms, p1 Tone (wet high cut 1..20 kHz), p2 Level -12..+12 dB (64 = 0 dB),
 * p3 Mix (dry stays at unity up to 50 %, wet reaches unity at 50 %). */
#ifndef TONEX_CONV_REV_H
#define TONEX_CONV_REV_H

#include <stddef.h>
#include <stdint.h>
#include "fx.h"
#include "cold.h"

#ifdef TONEX_PEDAL_IK129
#define CONV_REV_MAX_SAMPLES (48000u * 4u) /* 4 s on the TONEX Pedal (32 MB SDRAM) */
#else
#define CONV_REV_MAX_SAMPLES (48000u * 2u) /* 2 s on the ToneX One (16 MB SDRAM) */
#endif

enum {
    CONV_REV_EMPTY    = 0, /* no IR: the block passes audio through */
    CONV_REV_UPLOAD   = 1, /* receiving samples */
    CONV_REV_BUILDING = 2, /* computing partition spectra in the background */
    CONV_REV_READY    = 3,
    CONV_REV_NO_MEM   = 4, /* SDRAM missing or too small */
    CONV_REV_NO_CODE  = 5  /* the engine was not loaded: a RAM boot whose cold blob did not fit whole */
};

/* The engine's code is there (cold.h OCRAM_TEXT): check before calling any conv_rev_* function. */
static inline int conv_rev_loaded(void) { return ext_ocram_ready(); }

/* Claims SDRAM; call before looper_init() takes the rest. Returns 1 when available. */
int  conv_rev_init(void);
size_t conv_rev_sdram_bytes(void);
void conv_rev_begin_block(void);
/* The block size changed (DSP_RUNTIME_AUDIO_MODE): the next block starts the engine clean. */
void conv_rev_restart(void);
void conv_rev_process(int sidx, float l[DSP_MAX_BLOCK_SIZE], float r[DSP_MAX_BLOCK_SIZE], const fx_block_t *b);

/* Upload (main loop). Each returns 1 on success. */
int  conv_rev_upload_begin(uint32_t len, uint8_t channels);
int  conv_rev_upload_put(uint8_t ch, uint32_t offset, const float *pcm, uint32_t n);
int  conv_rev_upload_commit(void);
void conv_rev_clear(void);
/* One bounded background slice of the spectrum build; returns 1 when it did work. */
int  conv_rev_build_step(void);
/* Main-loop idle time: one bounded slice of the spectrum build or of a long partition level's job
 * (levels CR_BG_FIRST.. run here, the audio block only steps in near a job's deadline). Returns 1
 * when it did work. Runs in the same thread as the audio blocks, between them. */
int  conv_rev_bg_step(void);

/* SysEx IR_REVERB (0x0F, host -> pedal), RAM only:
 *   <0 BEGIN> <channels 1|2> <len 3x7 LE>
 *   <1 DATA> <ch> <offset 3x7 LE> <n <= 64> <flags: bit0 reply> <n samples, each 4x7 LE: signed 28-bit, 2^27 = 1.0>
 *   <2 COMMIT> (the spectra build in the background; poll STATUS for READY)  <3 STATUS>  <4 CLEAR>  <7 PROFILE>
 * Reply 0x3E (pedal -> host 0x0F is PRESETS_PAGE; host -> pedal 0x3E is SLOT_DRAFT):
 *   <sub> <ok> <state> <channels> <len 3x7> <received 3x7> <max len 3x7>
 *   <6 x (avg 3x7, max 3x7)>: DSP cycles / 16 per block for levels 0..4 and the whole block,
 *   <late 3x7> <assist 3x7> <longest idle slice / 16, 3x7> <3 x tail job cycles / 256, 3x7>  (73 bytes)
 * PROFILE replies <sub 7> <1> <5 levels x 5 phases, cycles / 16, 3x7> (83 bytes). Without the engine's code
 * (conv_rev_loaded() 0) main.c replies <sub> <0> <CONV_REV_NO_CODE> and zeros (19 bytes). */
#define CONV_REV_REPLY_MAX 83u
/* Runs one command (p: the bytes after 0x0F) and fills m[5..] (m[0..4]: the 0x3E header) with its
 * reply. Returns the reply's length, 0 for none (DATA without bit 0). */
uint32_t conv_rev_sysex(const uint8_t *p, int plen, uint8_t m[CONV_REV_REPLY_MAX]);

typedef struct {
    uint8_t  state;     /* CONV_REV_* */
    uint8_t  channels;
    uint32_t len;       /* IR samples per channel */
    uint32_t received;  /* samples received since upload_begin (both channels) */
    uint32_t max_len;
    uint32_t cyc_avg[6], cyc_max[6]; /* DSP cycles per block: levels 0..4 (average includes idle-time work), then the whole block */
    uint32_t late;      /* background jobs dropped at their deadline (overload) */
    uint32_t assist;    /* audio blocks that helped a background job near its deadline */
    uint32_t bg_max;    /* longest background slice, cycles (last 1024 blocks) */
    uint32_t job_est[3]; /* levels 2..4: cycles per tail job (last completed, grown after a drop) */
    uint32_t phase_cyc[5][5]; /* per level: cycles of the last finished job's FWD, POST, CMAC, INV, OLA.
                               * With level 0 unused (CR_FIRST > 0), row 0 is the DMA state instead:
                               * levels with DMA on (bit 6 + l), last-level loads, waits, DMA_ES, longest
                               * load seen (each x16 but the longest load) */
} conv_rev_status_t;
void conv_rev_get_status(conv_rev_status_t *s);

#endif
