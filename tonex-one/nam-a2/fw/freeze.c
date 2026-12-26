/* freeze.c - Audio Freeze: a grain cloud that keeps a chord ringing, with a Motion control (v1.3.68).
 *
 * What it does: the input is always recorded (mono, 2.7 s ring, plus one level per 1 ms block).
 * On trigger it finds the last strum in the level history, skips its attack (100 ms), and takes
 * up to 1 s of the ringing part. That segment is replayed as a cloud of long Hann-windowed grains
 * that start at random places and random times, each scaled so the chord's decay is flattened
 * out. Overlapping copies beat against each other slowly the way held strings do, and nothing
 * repeats at a fixed rate (v1.3.67's spectral freeze resynthesised one 43 ms snapshot every
 * 10.7 ms: a strong 93.75 Hz throb that players heard as a robotic, fast loop).
 *
 * Motion (per preset, fx_tone.frz_motion_cc, passed in by dsp.c; default 25 %) sets how much the
 * copies move:
 *   0 %   2 grains of 0.6-0.9 s, each new one moved (+-12 ms) to where its waveform lines up with
 *         the grain it overlaps (WSOLA), the same in both channels: still, like a held chord.
 *   100 % 8 grains of 0.18-0.32 s at random, independent left and right: a lush, chorus-like swirl.
 *
 * Cost: the D-cache is off (board.c), so every SDRAM access is a separate ~100+ cycle bus
 * transaction. Samples are int16 packed 4 per 64-bit word: capture is 12 stores per block, a
 * grain 12-13 loads per block. Window, gain and fade are stepped linearly across each block
 * (error below -70 dB for grains of 100 ms and more). The trigger's analysis and every alignment
 * search are cut into slices of at most ~60 transactions, one slice per block (the host test
 * test_freeze.c counts them with FRZ_SD()). Nothing is cleared in SDRAM on reset. */
#include "freeze.h"
#include "sdram.h"
#include "cold.h"
#include <stddef.h>

/* Once-per-trigger code: small (ITCM is nearly full), still zero-wait. */
#define FRZ_SMALL __attribute__((optimize("Os")))
/* Helpers: inlined where hot; any out-of-line copy goes to ITCM too, never to the full OCRAM image. */
#define FRZ_HELPER static inline __attribute__((section(".extitcm")))

extern void *memset(void *dst, int c, size_t n);

/* Counts SDRAM transactions in the host test; nothing on the pedal. */
#ifndef FRZ_SD
#define FRZ_SD(n) ((void)0)
#endif

#define FRZ_RING      131072u            /* mono int16 samples per ring (2.73 s) */
#define FRZ_RMASK     (FRZ_RING - 1u)
#define FRZ_RWORDS    (FRZ_RING / 4u)
#define FRZ_NRING     3u                 /* live, frozen, and the one an old pad is fading out of */
#define FRZ_LVL       4096u              /* 1 ms levels per ring (4.1 s, longer than the ring) */
#define FRZ_LMASK     (FRZ_LVL - 1u)
#define FRZ_LWORDS    (FRZ_LVL / 4u)
#define FRZ_HIST      2048u              /* levels loaded at a trigger (2 s) */
#define FRZ_SEG_MAX   1000u              /* longest segment, ms (= blocks) */
#define FRZ_SEG_MIN   200u               /* shortest segment, ms */
#define FRZ_SKIP      100u               /* attack skipped after the strum, ms */
#define FRZ_MAXV      12u                /* grain voices per channel (8 + an old pad fading out) */
#define FRZ_A         576u               /* alignment search: +-12 ms */
#define FRZ_W         480u               /* alignment window: 10 ms */
#ifdef DSP_RUNTIME_AUDIO_MODE
#define FRZ_JOB_WORDS      (DSP_IS_LOW_LATENCY ? 15u : 60u)
#define FRZ_COARSE_PER_BLK (DSP_IS_LOW_LATENCY ? 20u : 80u)
#elif DSP_BLOCK_SIZE <= 12
#define FRZ_JOB_WORDS      15u           /* SDRAM loads per block while an alignment loads */
#define FRZ_COARSE_PER_BLK 20u           /* coarse candidates per block (120 MACs each) */
#elif DSP_BLOCK_SIZE <= 24
#define FRZ_JOB_WORDS      30u
#define FRZ_COARSE_PER_BLK 40u
#else
#define FRZ_JOB_WORDS      60u           /* SDRAM loads per block while an alignment loads */
#define FRZ_COARSE_PER_BLK 80u           /* coarse candidates per block (120 MACs each) */
#endif
#define FRZ_XFADE     2400u              /* an old pad's grains fade out over 50 ms on a new trigger */
#define FRZ_N         2048u              /* cosine table period */
#define FRZ_Q         (FRZ_N / 4u)

/* ITCM scratch (int16): levels [0, 2048) during the trigger analysis, then the gain table
 * (Q12, one entry per ms of the segment) in [0, 1000); the alignment's reference and region. */
#define SCR_LEN       4096u
#define SCR_GT        0u
#define SCR_REF       1024u
#define SCR_REF_WORDS ((FRZ_W + 4u) / 4u + 1u)
#define SCR_REG       1536u
#define SCR_REG_WORDS ((2u * FRZ_A + FRZ_W + 4u) / 4u + 1u)
typedef char frz_scr_check[(SCR_REG + 4u * SCR_REG_WORDS <= SCR_LEN && SCR_REF + 4u * SCR_REF_WORDS <= SCR_REG &&
                            SCR_GT + FRZ_SEG_MAX <= SCR_REF && FRZ_HIST <= SCR_LEN) ? 1 : -1];

/* Trigger analysis, one step per block: load the level history (4), find the strum and build
 * the gain table (1), start the grains (1). */
#define FRZ_PREP_LOAD   0u
#define FRZ_PREP_ANA    4u
#define FRZ_PREP_START  5u
#define FRZ_PREP_DONE   6u

enum { JOB_IDLE = 0, JOB_LOAD, JOB_COARSE, JOB_FINE };

typedef struct {
    const uint64_t *ring;   /* the ring this grain reads */
    uint32_t pos;           /* next sample (absolute; masked on read) */
    uint32_t left;          /* samples left, 0 = free */
    uint32_t ph, inc;       /* Hann phase, Q32 */
    float    g;             /* Motion's level norm; for an old pad's grain, its whole gain */
    float    fade, dfade;   /* 1, or falling for an old pad's grains */
    uint32_t wi;            /* index of the cached word */
    uint64_t w;
} frz_voice_t;

typedef struct {
    int32_t  due;           /* samples until the next grain starts */
    uint32_t nx_pos;        /* where it starts (moved by the alignment when that finishes) */
    uint32_t nx_len;
    uint32_t ref_pos;       /* the overlapped grain's sample at the next start */
    uint8_t  active;
    uint8_t  want_job;      /* waiting for the alignment search */
} frz_chan_t;

typedef struct {
    int64_t  best;
    uint32_t ref0, reg0;    /* word-aligned sample starts */
    uint32_t tgt;           /* unaligned start; candidates tgt - A .. tgt + A */
    int32_t  best_d;
    uint16_t k;
    uint8_t  stage, ch;
} frz_job_t;

/* SDRAM (~800 KB): capture rings (mono int16) and level rings (uint16 RMS, one per block). */
static uint64_t *g_ring[FRZ_NRING];
static uint64_t *g_lvl[FRZ_NRING];

/* ITCM: scratch, Q15 cosine table, grain voices. */
static int16_t     g_scr[SCR_LEN]       __attribute__((section(".noinit_itcm"))); /* 8,192 B */
static int16_t     g_cos[FRZ_Q + 1u]    __attribute__((section(".noinit_itcm"))); /* 1,026 B */
static frz_voice_t g_v[2][FRZ_MAXV]     __attribute__((section(".noinit_itcm"))); /* 1,152 B */

static frz_chan_t g_ch[2]       __attribute__((section(".dtcm")));
static frz_job_t  g_job         __attribute__((section(".dtcm")));
static uint64_t g_lvl_word      __attribute__((section(".dtcm"))); /* levels not stored yet */
static float    g_rms_sq        __attribute__((section(".dtcm"))); /* 1 ms (48-sample) RMS accumulator */
static uint32_t g_lvl_blk       __attribute__((section(".dtcm"))); /* monotonic 1 ms RMS block index */
static uint8_t  g_rms_pos       __attribute__((section(".dtcm"))); /* 0..47 sample phase inside 1 ms RMS window */
static uint32_t g_wr            __attribute__((section(".dtcm"))); /* samples written (48 per block) */
static uint32_t g_fill          __attribute__((section(".dtcm"))); /* valid samples in the live ring */
static uint32_t g_snap_end      __attribute__((section(".dtcm"))); /* sample count at the trigger */
static uint32_t g_snap_lvl_end  __attribute__((section(".dtcm"))); /* monotonic 1 ms RMS index at the trigger */
static uint32_t g_snap_fill     __attribute__((section(".dtcm")));
static uint32_t g_seg0          __attribute__((section(".dtcm"))); /* segment [g_seg0, g_snap_end) */
static uint32_t g_segn          __attribute__((section(".dtcm"))); /* gain table entries (ms) */
static uint32_t g_rng           __attribute__((section(".dtcm")));
static float    g_motion        __attribute__((section(".dtcm"))); /* 0..1 */
static float    g_env           __attribute__((section(".dtcm")));
static float    g_lp_l          __attribute__((section(".dtcm")));
static float    g_lp_r          __attribute__((section(".dtcm")));

static volatile uint8_t g_trig_pressed = 0u;
static volatile uint8_t g_trig_edge    = 0u;
static uint8_t  g_live_idx      __attribute__((section(".dtcm")));
static uint8_t  g_snap_idx      __attribute__((section(".dtcm")));
static uint8_t  g_frozen        __attribute__((section(".dtcm")));
static uint8_t  g_last_mode     __attribute__((section(".dtcm"))); /* 0 = Latch, 1 = Momentary */
static uint8_t  g_has_snap      __attribute__((section(".dtcm")));
static uint8_t  g_prep_step     __attribute__((section(".dtcm")));

/* Grains that had to start before their alignment finished (stays 0 at the default Motion;
 * checked by the host test). */
static uint32_t g_frz_late      __attribute__((section(".dtcm")));

FRZ_HELPER int16_t frz_f_to_q15(float x) {
    if (x > 0.999f)  x = 0.999f;
    if (x < -0.999f) x = -0.999f;
    return (int16_t)(x * 32760.0f);
}

/* cos(x) for x in [0, pi/2]: Taylor to x^14, < 1e-10 error, zero libm. */
static inline float frz_cos_q(float x) {
    float x2 = x * x;
    return 1.0f + x2 * (-1.0f / 2.0f + x2 * (1.0f / 24.0f + x2 * (-1.0f / 720.0f +
           x2 * (1.0f / 40320.0f + x2 * (-1.0f / 3628800.0f + x2 * (1.0f / 479001600.0f +
           x2 * (-1.0f / 87178291200.0f)))))));
}

/* cos(2*pi*k/2048) from the ITCM Q15 table (< 3e-5 error). */
FRZ_HELPER float frz_cos(uint32_t k) {
    k &= (FRZ_N - 1u);
    int32_t v;
    if (k <= FRZ_Q)           v =  (int32_t)g_cos[k];
    else if (k <= 2u * FRZ_Q) v = -(int32_t)g_cos[2u * FRZ_Q - k];
    else if (k <= 3u * FRZ_Q) v = -(int32_t)g_cos[k - 2u * FRZ_Q];
    else                      v =  (int32_t)g_cos[FRZ_N - k];
    return (float)v * (1.0f / 32767.0f);
}

/* Hann window at a Q32 phase (0 and 2^32 are the grain's ends), table-interpolated. */
FRZ_HELPER float frz_hann(uint32_t ph) {
    uint32_t k = ph >> 21;
    float fr = (float)((ph >> 5) & 0xFFFFu) * (1.0f / 65536.0f);
    float c0 = frz_cos(k), c1 = frz_cos(k + 1u);
    return 0.5f - 0.5f * (c0 + (c1 - c0) * fr);
}

/* Fast positive sqrt(x) (zero libm; 3 Newton steps from IEEE-754 half-exponent seed). */
FRZ_HELPER float frz_sqrt(float x) {
    if (x <= 0.0f) return 0.0f;
    union { float f; uint32_t u; } v = { x };
    v.u = (v.u >> 1) + 0x1FC00000u;
    float y = v.f;
    y = 0.5f * (y + x / y);
    y = 0.5f * (y + x / y);
    y = 0.5f * (y + x / y);
    return y;
}

/* Fast 2^x approximation for exponential Rise/Fall times (zero libm calls). */
FRZ_HELPER float frz_exp2(float x) {
    if (x < -16.0f) x = -16.0f;
    if (x >  16.0f) x =  16.0f;
    int xi = (int)x;
    if (x < 0.0f && (float)xi != x) xi--;
    float f = x - (float)xi;
    float p = 1.0f + f * (0.693147f + f * (0.240226f + f * 0.055504f));
    union { uint32_t u; float f; } sc;
    sc.u = (uint32_t)(xi + 127) << 23;
    return p * sc.f;
}

FRZ_HELPER uint32_t frz_rand(void) {
    uint32_t x = g_rng;
    x ^= x << 13; x ^= x >> 17; x ^= x << 5;
    g_rng = x;
    return x;
}

/* Uniform in [0, n) (n > 0). */
FRZ_HELPER uint32_t frz_rand_below(uint32_t n) {
    return (uint32_t)(((uint64_t)frz_rand() * (uint64_t)n) >> 32);
}

/* Uniform in [-1, 1). */
FRZ_HELPER float frz_rand_pm1(void) {
    return (float)(int32_t)frz_rand() * (1.0f / 2147483648.0f);
}

/* ---- Motion: grain count, lengths, timing jitter, alignment and stereo from 0..1 ---- */

typedef struct {
    uint32_t voices;
    uint32_t len_lo, len_hi;  /* samples */
    float    jitter;
    float    stereo;          /* 0 = right copies left, 1 = independent right */
    float    norm;            /* 1 / expected level of the overlapping grains */
    uint8_t  align;
} frz_shape_t;

FRZ_HELPER frz_shape_t frz_shape(void) {
    frz_shape_t s;
    float m = g_motion;
    s.voices = (uint32_t)(2.0f + 6.0f * m + 0.5f);
    float seg = (float)(g_snap_end - g_seg0);
    float hi = (900.0f + (320.0f - 900.0f) * m) * 48.0f;
    float lo = (600.0f + (180.0f - 600.0f) * m) * 48.0f;
    if (hi > 0.8f * seg) hi = 0.8f * seg;
    if (lo > 0.8f * hi) lo = 0.8f * hi;
    s.len_hi = (uint32_t)hi;
    s.len_lo = (uint32_t)lo;
    s.jitter = 0.08f + (0.35f - 0.08f) * m;
    s.align  = (m < 0.55f) ? 1u : 0u;
    float st = (m - 0.2f) * (1.0f / 0.6f);
    s.stereo = st < 0.0f ? 0.0f : (st > 1.0f ? 1.0f : st);
    /* grains add in power when their phases are unrelated: v overlapping Hann^2 average 0.375 v */
    s.norm = 1.0f / frz_sqrt(0.375f * (float)s.voices);
    if (s.align && s.voices <= 3u) s.norm *= 0.8f;
    return s;
}

FRZ_HELPER uint32_t frz_rand_len(const frz_shape_t *s) {
    return s->len_lo + frz_rand_below(s->len_hi - s->len_lo + 1u);
}

/* Level-flattening gain at an absolute sample of the segment. */
FRZ_HELPER float frz_gain_at(uint32_t pos) {
    uint32_t i = (pos - g_seg0) / 48u;
    if (i >= g_segn) i = g_segn - 1u;
    return (float)(uint16_t)g_scr[SCR_GT + i] * (1.0f / 4096.0f);
}

/* Random start for a grain of `len` samples, keeping `margin` from both ends when it can. */
FRZ_HELPER uint32_t frz_rand_pos(uint32_t len, uint32_t margin) {
    uint32_t seg = g_snap_end - g_seg0;
    if (seg <= len) return g_seg0;
    uint32_t span = seg - len;
    if (span > 2u * margin + 1u) return g_seg0 + margin + frz_rand_below(span - 2u * margin);
    return g_seg0 + frz_rand_below(span + 1u);
}

EXT_ITCM FRZ_SMALL static void frz_start_voice(uint32_t ch, uint32_t pos, uint32_t len, uint32_t n0, float norm) {
    if (len < 96u || n0 >= len) return;
    frz_voice_t *v = 0;
    float lowest = 2.0f;
    for (uint32_t i = 0u; i < FRZ_MAXV; i++) {
        frz_voice_t *c = &g_v[ch][i];
        if (c->left == 0u) { v = c; break; }
        if (c->dfade > 0.0f && c->fade < lowest) { lowest = c->fade; v = c; }  /* steal an old pad's grain */
    }
    if (!v) return;
    v->ring  = g_ring[g_snap_idx];
    v->inc   = (uint32_t)(4294967295u / len);
    v->ph    = v->inc * n0;
    v->pos   = pos + n0;
    v->left  = len - n0;
    v->g     = norm;
    v->fade  = 1.0f;
    v->dfade = 0.0f;
    v->wi    = 0xFFFFFFFFu;
}

/* Plans channel ch's next grain. The grain it will overlap is at ref_pos with ref_left samples
 * to go; it started `elapsed` samples ago and is cur_len long. With alignment on, the search is
 * queued. */
EXT_ITCM FRZ_SMALL static void frz_plan_next(uint32_t ch, const frz_shape_t *s, uint32_t ref_pos, uint32_t ref_left,
                                            uint32_t cur_len, uint32_t elapsed) {
    frz_chan_t *c = &g_ch[ch];
    float step = (float)cur_len / (float)s->voices * (1.0f + s->jitter * frz_rand_pm1());
    int32_t due = (int32_t)step - (int32_t)elapsed;
    if (due < 48) due = 48;
    c->due      = due;
    c->nx_len   = frz_rand_len(s);
    c->nx_pos   = frz_rand_pos(c->nx_len, FRZ_A);
    c->want_job = 0u;
    if (s->align && (uint32_t)due + FRZ_W + 8u < ref_left &&
        g_snap_end - g_seg0 >= c->nx_len + 2u * FRZ_A + 8u) {
        c->ref_pos  = ref_pos + (uint32_t)due;
        c->want_job = 1u;
    }
}

/* Fills channel ch with grains at full density (each already part-way through), so the pad
 * starts at its level instead of building up. */
EXT_ITCM FRZ_SMALL static void frz_fill_channel(uint32_t ch, const frz_shape_t *s) {
    uint32_t len = 0u, pos = 0u, n0 = 0u;
    for (uint32_t k = 0u; k < s->voices; k++) {
        len = frz_rand_len(s);
        n0  = len * (2u * (s->voices - 1u - k) + 1u) / (2u * s->voices);  /* < 2^20: 32-bit math */
        pos = frz_rand_pos(len, 0u);
        frz_start_voice(ch, pos, len, n0, s->norm);
    }
    g_ch[ch].active = 1u;
    /* the last one started is the youngest: the next grain overlaps it */
    frz_plan_next(ch, s, pos + n0, len - n0, len, n0);
}

/* ---- Trigger ---- */

EXT_ITCM FRZ_SMALL static void capture_snapshot(void) {
    /* store the levels of the unfinished word, then rotate: frozen <- live, the old frozen ring
     * keeps feeding the fading grains of the previous pad, live <- the oldest ring */
    g_lvl[g_live_idx][(g_lvl_blk & FRZ_LMASK) >> 2] = g_lvl_word;
    FRZ_SD(1);
    uint8_t fresh = (uint8_t)(3u - g_live_idx - g_snap_idx);
    for (uint32_t ch = 0u; ch < 2u; ch++) {
        for (uint32_t i = 0u; i < FRZ_MAXV; i++) {
            frz_voice_t *v = &g_v[ch][i];
            if (v->left == 0u) continue;
            if (v->ring == g_ring[fresh]) { v->left = 0u; continue; }  /* about to be overwritten */
            if (v->dfade == 0.0f) {
                /* the gain table is about to be rebuilt: keep this grain's gain as it is now */
                v->g *= frz_gain_at(v->pos);
                v->dfade = 1.0f / (float)FRZ_XFADE;
            }
        }
        g_ch[ch].active   = 0u;
        g_ch[ch].want_job = 0u;
    }
    g_job.stage = JOB_IDLE;
    g_snap_idx  = g_live_idx;
    g_live_idx  = fresh;
    uint32_t rem = g_rms_pos;
    g_snap_end     = g_wr - rem;
    g_snap_lvl_end = g_lvl_blk;
    g_snap_fill = (g_fill > rem) ? (g_fill - rem) : 0u;
    g_fill      = 0u;
    g_lvl_word  = 0u;
    g_rms_sq    = 0.0f;
    g_rms_pos   = 0u;
    g_has_snap  = 1u;
    g_prep_step = FRZ_PREP_LOAD;
}

/* The level history covers blocks [B0, B0 + FRZ_HIST): the press block rounded up to a word. */
FRZ_HELPER uint32_t frz_hist_b0(void) {
    return ((g_snap_lvl_end + 3u) & ~3u) - FRZ_HIST;
}

EXT_ITCM FRZ_SMALL static void frz_prep_load(uint32_t part) {
    const uint64_t *lv = g_lvl[g_snap_idx];
    uint32_t w0 = frz_hist_b0() / 4u + part * (FRZ_HIST / 16u);
    uint16_t *dst = (uint16_t *)&g_scr[part * (FRZ_HIST / 4u)];
    for (uint32_t i = 0u; i < FRZ_HIST / 16u; i++) {
        uint64_t w = lv[(w0 + i) & (FRZ_LWORDS - 1u)];
        FRZ_SD(1);
        dst[4u * i + 0u] = (uint16_t)w;
        dst[4u * i + 1u] = (uint16_t)(w >> 16);
        dst[4u * i + 2u] = (uint16_t)(w >> 32);
        dst[4u * i + 3u] = (uint16_t)(w >> 48);
    }
}

/* Finds the last strum, picks the segment, and turns its levels into the gain table. */
EXT_ITCM FRZ_SMALL static void frz_prep_analyse(void) {
    uint16_t *q = (uint16_t *)g_scr;
    uint32_t p  = g_snap_lvl_end - frz_hist_b0();      /* scratch index of the press block */
    uint32_t nvalid = g_snap_fill / 48u;
    uint32_t first = (nvalid >= p) ? 0u : p - nvalid; /* older levels are stale */
    for (uint32_t k = 0u; k < first; k++) q[k] = 0u;

    /* 10 ms RMS of the levels, in place */
    float ring10[10] = { 0 };
    float sum = 0.0f;
    for (uint32_t k = 0u; k < p; k++) {
        float v = (float)q[k];
        float v2 = v * v;
        sum += v2 - ring10[k % 10u];
        ring10[k % 10u] = v2;
        float s = frz_sqrt((sum > 0.0f ? sum : 0.0f) * 0.1f);
        q[k] = (uint16_t)(s > 65535.0f ? 65535.0f : s);
    }

    /* last strum: a jump of more than 6 dB over 30 ms, above -60 dBFS */
    uint32_t onset = first;
    uint32_t lo = first + 30u;
    for (uint32_t k = p; k-- > lo;) {
        if (q[k] > 66u && (uint32_t)q[k] > 2u * (uint32_t)q[k - 30u]) { onset = k; break; }
    }
    uint32_t start = onset + FRZ_SKIP;
    if (p > FRZ_SEG_MAX && start < p - FRZ_SEG_MAX) start = p - FRZ_SEG_MAX;
    if (start + FRZ_SEG_MIN > p) start = (p > FRZ_SEG_MIN) ? p - FRZ_SEG_MIN : 0u;
    if (start < first) start = first;
    if (start + 8u > p) start = (p > 8u) ? p - 8u : 0u;

    /* level at the press: RMS of the last 50 ms */
    float t2 = 0.0f;
    uint32_t tn = 0u;
    for (uint32_t k = (p > 50u ? p - 50u : 0u); k < p; k++) { float v = (float)q[k]; t2 += v * v; tn++; }
    float target = tn ? frz_sqrt(t2 / (float)tn) : 0.0f;

    uint32_t n = p - start;
    for (uint32_t i = 0u; i < n; i++) {
        float lv = (float)q[start + i];
        float g = 1.0f;
        if (target > 33.0f) {
            float floor_lv = 0.25f * target;
            g = target / (lv > floor_lv ? lv : floor_lv);
            if (g < 0.25f) g = 0.25f;
        }
        q[SCR_GT + i] = (uint16_t)(g * 4096.0f + 0.5f);
    }
    g_segn = n ? n : 1u;
    g_seg0 = g_snap_end - n * 48u;
}

EXT_ITCM FRZ_SMALL static void freeze_prep_step(void) {
    uint8_t st = g_prep_step;
    if (st < FRZ_PREP_ANA) {
        frz_prep_load(st);
    } else if (st == FRZ_PREP_ANA) {
        frz_prep_analyse();
    } else {
        frz_shape_t s = frz_shape();
        frz_fill_channel(0u, &s);
        if (s.stereo > 0.0f) frz_fill_channel(1u, &s);
    }
    g_prep_step = (uint8_t)(st + 1u);
}

/* ---- Alignment (WSOLA): where the planned grain's waveform best matches the one it overlaps ---- */

EXT_ITCM FRZ_SMALL static void frz_job_begin(uint32_t ch) {
    frz_chan_t *c = &g_ch[ch];
    uint32_t tgt = c->nx_pos;
    if (tgt < g_seg0 + FRZ_A) tgt = g_seg0 + FRZ_A;
    if (tgt + c->nx_len + FRZ_A > g_snap_end) tgt = g_snap_end - c->nx_len - FRZ_A;
    c->nx_pos    = tgt;
    c->want_job  = 0u;
    g_job.ch     = (uint8_t)ch;
    g_job.tgt    = tgt;
    g_job.ref0   = c->ref_pos & ~3u;
    g_job.reg0   = (tgt - FRZ_A) & ~3u;
    g_job.k      = 0u;
    g_job.best   = INT64_MIN;
    g_job.best_d = (int32_t)FRZ_A;
    g_job.stage  = JOB_LOAD;
}

FRZ_HELPER int64_t frz_dot(const int16_t *a, const int16_t *b, uint32_t n, uint32_t step) {
    int64_t acc = 0;
    for (uint32_t j = 0u; j < n; j += step) acc += (int32_t)a[j] * (int32_t)b[j];
    return acc;
}

EXT_ITCM FRZ_SMALL static void frz_job_step(void) {
    const int16_t *ref = &g_scr[SCR_REF + (g_ch[g_job.ch].ref_pos - g_job.ref0)];
    const int16_t *reg = &g_scr[SCR_REG + ((g_job.tgt - FRZ_A) - g_job.reg0)];
    if (g_job.stage == JOB_LOAD) {
        const uint64_t *ring = g_ring[g_snap_idx];
        uint32_t total = SCR_REF_WORDS + SCR_REG_WORDS;
        uint32_t end = g_job.k + FRZ_JOB_WORDS;
        if (end > total) end = total;
        for (uint32_t k = g_job.k; k < end; k++) {
            uint32_t wi;
            int16_t *dst;
            if (k < SCR_REF_WORDS) { wi = (g_job.ref0 >> 2) + k; dst = &g_scr[SCR_REF + 4u * k]; }
            else { wi = (g_job.reg0 >> 2) + (k - SCR_REF_WORDS); dst = &g_scr[SCR_REG + 4u * (k - SCR_REF_WORDS)]; }
            uint64_t w = ring[wi & (FRZ_RWORDS - 1u)];
            FRZ_SD(1);
            dst[0] = (int16_t)w; dst[1] = (int16_t)(w >> 16); dst[2] = (int16_t)(w >> 32); dst[3] = (int16_t)(w >> 48);
        }
        g_job.k = (uint16_t)end;
        if (end == total) { g_job.k = 0u; g_job.stage = JOB_COARSE; }
    } else if (g_job.stage == JOB_COARSE) {
        /* every 4th lag, every 4th sample */
        uint32_t d = g_job.k * 4u, n = 0u;
        for (; d <= 2u * FRZ_A && n < FRZ_COARSE_PER_BLK; d += 4u, n++) {
            int64_t c = frz_dot(ref, reg + d, FRZ_W, 4u);
            if (c > g_job.best) { g_job.best = c; g_job.best_d = (int32_t)d; }
        }
        g_job.k = (uint16_t)(d / 4u);
        if (d > 2u * FRZ_A) g_job.stage = JOB_FINE;
    } else {
        int32_t d0 = g_job.best_d - 3, d1 = g_job.best_d + 3;
        if (d0 < 0) d0 = 0;
        if (d1 > (int32_t)(2u * FRZ_A)) d1 = (int32_t)(2u * FRZ_A);
        int64_t best = INT64_MIN;
        int32_t bd = g_job.best_d;
        for (int32_t d = d0; d <= d1; d++) {
            int64_t c = frz_dot(ref, reg + d, FRZ_W, 1u);
            if (c > best) { best = c; bd = d; }
        }
        g_ch[g_job.ch].nx_pos = g_job.tgt - FRZ_A + (uint32_t)bd;
        g_job.stage = JOB_IDLE;
    }
}

/* ---- Public ---- */

void freeze_init(void) {
    if (!g_ring[0] && sdram_ok()) {
        for (uint32_t i = 0u; i < FRZ_NRING; i++) {
            g_ring[i] = (uint64_t *)sdram_alloc(FRZ_RWORDS * sizeof(uint64_t));
            g_lvl[i]  = (uint64_t *)sdram_alloc(FRZ_LWORDS * sizeof(uint64_t));
        }
        for (uint32_t k = 0u; k <= FRZ_Q; k++) {
            float c = frz_cos_q((float)k * (6.28318531f / (float)FRZ_N));
            int32_t q = (int32_t)(c * 32767.0f + (c >= 0.0f ? 0.5f : -0.5f));
            if (q >  32767) q =  32767;
            if (q < -32767) q = -32767;
            g_cos[k] = (int16_t)q;
        }
        g_cos[FRZ_Q] = 0;
    }
    freeze_reset();
}

/* Also runs at a preset switch (dsp.c): touches no SDRAM. Motion stays (it is the preset's). */
void freeze_reset(void) {
    memset(g_v, 0, sizeof(g_v));
    memset(g_ch, 0, sizeof(g_ch));
    g_job.stage    = JOB_IDLE;
    g_wr           = 0u;
    g_fill         = 0u;
    g_snap_end     = 0u;
    g_snap_lvl_end = 0u;
    g_snap_fill    = 0u;
    g_seg0         = 0u;
    g_segn         = 1u;
    g_rng          = 0x9E3779B9u;
    g_lvl_word     = 0u;
    g_rms_sq       = 0.0f;
    g_lvl_blk      = 0u;
    g_rms_pos      = 0u;
    g_env          = 0.0f;
    g_lp_l         = 0.0f;
    g_lp_r         = 0.0f;
    g_live_idx     = 0u;
    g_snap_idx     = 1u;
    g_frozen       = 0u;
    g_has_snap     = 0u;
    g_prep_step    = FRZ_PREP_DONE;
    g_trig_pressed = 0u;
    g_trig_edge    = 0u;
}

void freeze_set_trigger(int pressed) {
    uint8_t p = pressed ? 1u : 0u;
    if (p && !g_trig_pressed) {
        g_trig_edge = 1u;
    }
    g_trig_pressed = p;
}

int freeze_trigger_held(void) {
    return g_trig_pressed ? 1 : 0;
}

int freeze_is_active(void) {
    return g_frozen ? 1 : 0;
}

/* Adds one channel's grains for this block into acc (window x gain x fade stepped linearly). */
EXT_ITCM static void frz_render_channel(uint32_t ch, float acc[DSP_MAX_BLOCK_SIZE]) {
    for (uint32_t i = 0u; i < FRZ_MAXV; i++) {
        frz_voice_t *v = &g_v[ch][i];
        uint32_t left = v->left;
        if (left == 0u) continue;
        uint32_t m = left < (uint32_t)DSP_BLOCK_SIZE ? left : (uint32_t)DSP_BLOCK_SIZE;
        float f0 = v->fade, f1 = f0;
        if (v->dfade > 0.0f) {
            f1 = f0 - v->dfade * (float)m;
            if (f1 < 0.0f) f1 = 0.0f;
        }
        uint32_t ph1 = v->ph + v->inc * m;
        /* level flattening from the gain table (1 per ms), fixed for an old pad's grains */
        float g0 = v->g, g1 = v->g;
        if (v->dfade == 0.0f) { g0 *= frz_gain_at(v->pos); g1 *= frz_gain_at(v->pos + m); }
        float a0 = frz_hann(v->ph) * g0 * f0;
        float a1 = (m == left) ? 0.0f : frz_hann(ph1) * g1 * f1;
        float da = (a1 - a0) * (1.0f / (float)m);
        float a = a0;
        const uint64_t *ring = v->ring;
        uint32_t pos = v->pos, wi = v->wi;
        uint64_t w = v->w;
        for (uint32_t n = 0u; n < m; n++) {
            uint32_t idx = (pos >> 2) & (FRZ_RWORDS - 1u);
            if (idx != wi) { w = ring[idx]; wi = idx; FRZ_SD(1); }
            float smp = (float)(int16_t)(w >> ((pos & 3u) << 4));
            acc[n] += smp * a;
            a += da;
            pos++;
        }
        v->pos  = pos;
        v->wi   = wi;
        v->w    = w;
        v->ph   = ph1;
        v->fade = f1;
        v->left = (f1 <= 0.0f) ? 0u : left - m;
    }
}

/* Starts the channel's planned grain when it is due, then plans the one after. */
EXT_ITCM FRZ_SMALL static void frz_schedule(uint32_t ch, const frz_shape_t *s) {
    frz_chan_t *c = &g_ch[ch];
    c->due -= DSP_BLOCK_SIZE;
    if (c->due > 0) return;
    if (g_job.stage != JOB_IDLE && g_job.ch == ch) { g_job.stage = JOB_IDLE; g_frz_late++; }
    else if (c->want_job) { c->want_job = 0u; g_frz_late++; }
    uint32_t len = c->nx_len, pos = c->nx_pos;
    if (len > s->len_hi) len = s->len_hi;          /* Motion moved since it was planned */
    if (pos + len > g_snap_end) pos = g_snap_end - len;
    frz_start_voice(ch, pos, len, 0u, s->norm);
    frz_plan_next(ch, s, pos, len, len, 0u);
}

/* Drops every grain (an old pad's included) and any pending alignment. */
EXT_ITCM FRZ_SMALL static void frz_silence(void) {
    for (uint32_t i = 0u; i < FRZ_MAXV; i++) { g_v[0][i].left = 0u; g_v[1][i].left = 0u; }
    g_ch[0].active = g_ch[1].active = 0u;
    g_ch[0].want_job = g_ch[1].want_job = 0u;
    g_job.stage = JOB_IDLE;
    g_lp_l = g_lp_r = 0.0f;
}

EXT_ITCM static void freeze_process_core(float l[DSP_MAX_BLOCK_SIZE], float r[DSP_MAX_BLOCK_SIZE], const fx_run_t *b, uint8_t motion_cc) {
    motion_cc &= 0x7Fu;
    g_motion = (motion_cc == 0u) ? 0.25f : (float)(motion_cc - 1u) * (1.0f / 126.0f);
    uint8_t mode = fx_sub_model(b->model) & 1u; /* 0 = Latch, 1 = Momentary */
    if (mode != g_last_mode) {
        g_last_mode = mode;
        if (mode == 1u && !g_trig_pressed) g_frozen = 0u;
    }

    if (mode == 0u) {
        if (g_trig_edge) {
            g_trig_edge = 0u;
            if (!g_frozen) {
                capture_snapshot();
                g_frozen = 1u;
            } else {
                g_frozen = 0u;
            }
        }
    } else {
        g_trig_edge = 0u;
        if (g_trig_pressed) {
            if (!g_frozen) {
                capture_snapshot();
                g_frozen = 1u;
            }
        } else {
            g_frozen = 0u;
        }
    }

    uint8_t ready = (g_has_snap && g_prep_step >= FRZ_PREP_DONE) ? 1u : 0u;
    uint8_t sounding = (g_frozen || g_env > 1e-4f) ? 1u : 0u;
    float st = 0.0f;

    /* one slice of background work per block */
    if (g_has_snap && g_prep_step < FRZ_PREP_DONE) {
        freeze_prep_step();
    } else if (ready && sounding) {
        if (g_job.stage != JOB_IDLE) {
            frz_job_step();
        } else {
            for (uint32_t ch = 0u; ch < 2u; ch++) {
                if (g_ch[ch].active && g_ch[ch].want_job && g_ch[ch].due > 24 * 48) { frz_job_begin(ch); break; }
            }
        }
    }

    if (ready && sounding) {
        frz_shape_t s = frz_shape();
        st = s.stereo;
        frz_schedule(0u, &s);
        if (st > 0.0f) {
            if (!g_ch[1].active) frz_fill_channel(1u, &s);
            else frz_schedule(1u, &s);
        } else if (g_ch[1].active) {
            g_ch[1].active = 0u;
            g_ch[1].want_job = 0u;
            if (g_job.stage != JOB_IDLE && g_job.ch == 1u) g_job.stage = JOB_IDLE;
            for (uint32_t i = 0u; i < FRZ_MAXV; i++) g_v[1][i].left = 0u;
        }
    } else if (!sounding && (g_ch[0].active || g_ch[1].active)) {
        frz_silence();  /* nothing leaks into the next pad */
    }

    /* capture: mono int16, 4 samples per 64-bit store (DSP_BLOCK_SIZE is a multiple of 4) */
    uint64_t *live = g_ring[g_live_idx];
    uint32_t wr = g_wr;
    uint64_t word = 0u;
    float sq = g_rms_sq;
    for (int i = 0; i < DSP_BLOCK_SIZE; i++) {
        float mo = 0.5f * (l[i] + r[i]);
        sq += mo * mo;
        word |= (uint64_t)(uint16_t)frz_f_to_q15(mo) << ((i & 3) * 16);
        if ((i & 3) == 3) {
            live[((wr + (uint32_t)i) & FRZ_RMASK) >> 2] = word;
            FRZ_SD(1);
            word = 0u;
        }
    }
    uint32_t wr_next = wr + (uint32_t)DSP_BLOCK_SIZE;
    g_rms_pos = (uint8_t)(g_rms_pos + (uint32_t)DSP_BLOCK_SIZE);
    if (g_rms_pos >= 48u) {
        /* 1 ms (48-sample) RMS level, 4 per 64-bit store */
        g_rms_pos = (uint8_t)(g_rms_pos - 48u);
        uint32_t blk = g_lvl_blk++;
        float rms = frz_sqrt(sq * (1.0f / 48.0f)) * 65535.0f;
        g_lvl_word |= (uint64_t)(uint16_t)(rms > 65535.0f ? 65535.0f : rms) << ((blk & 3u) * 16u);
        if ((blk & 3u) == 3u) {
            g_lvl[g_live_idx][(blk & FRZ_LMASK) >> 2] = g_lvl_word;
            FRZ_SD(1);
            g_lvl_word = 0u;
        }
        g_rms_sq = 0.0f;
    } else {
        g_rms_sq = sq;
    }
    g_wr   = wr_next;
    g_fill = (g_fill + (uint32_t)DSP_BLOCK_SIZE < FRZ_RING) ? g_fill + (uint32_t)DSP_BLOCK_SIZE : FRZ_RING;

    if (!sounding) return;

    float accl[DSP_MAX_BLOCK_SIZE], accr[DSP_MAX_BLOCK_SIZE];
    for (int i = 0; i < DSP_BLOCK_SIZE; i++) { accl[i] = 0.0f; accr[i] = 0.0f; }
    frz_render_channel(0u, accl);
    if (st > 0.0f) frz_render_channel(1u, accr);

    float pad_lvl = b->k[0] * (1.5f / 127.0f) * (1.0f / 32767.0f);
    float rise_ms = 5.0f  * frz_exp2(b->k[1] * (8.2288f / 127.0f));
    float fall_ms = 20.0f * frz_exp2(b->k[2] * (7.2288f / 127.0f));
    float rise_c  = 1.0f / (rise_ms * 48.0f);
    float fall_c  = 1.0f / (fall_ms * 48.0f);
    if (rise_c > 0.2f) rise_c = 0.2f;
    if (fall_c > 0.2f) fall_c = 0.2f;
    float tn   = b->k[3] * (1.0f / 127.0f);
    float lp_c = 0.07f + tn * tn * 0.88f;

    float env = g_env, lpl = g_lp_l, lpr = g_lp_r;
    float tgt = (g_frozen && ready) ? 1.0f : 0.0f;
    for (int i = 0; i < DSP_BLOCK_SIZE; i++) {
        float c = (tgt > env) ? rise_c : (ready ? fall_c : 0.015f);
        env += c * (tgt - env);
        float sl = accl[i];
        float sr = sl + st * (accr[i] - sl);
        lpl += lp_c * (sl - lpl);
        lpr += lp_c * (sr - lpr);
        float g = env * pad_lvl;
        l[i] += lpl * g;
        r[i] += lpr * g;
    }
    g_env  = env;
    g_lp_l = lpl;
    g_lp_r = lpr;
}

void freeze_process(float l[DSP_MAX_BLOCK_SIZE], float r[DSP_MAX_BLOCK_SIZE], const fx_run_t *b, uint8_t motion_cc) {
    if (!g_ring[0] || !g_ring[1] || !g_ring[2] || !g_lvl[2] || !ext_itcm_ready()) return;
    freeze_process_core(l, r, b, motion_cc);
}
