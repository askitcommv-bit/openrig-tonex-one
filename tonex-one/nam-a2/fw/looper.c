#include "looper.h"
#include "loop_eq.h"
#include "sdram.h"
#include "board.h"
#include "usb_dev.h"

#include <stddef.h>

#ifdef __arm__
#define LOOPER_COLD_OS COLD_TEXT __attribute__((optimize("Os")))
#else
#define LOOPER_COLD_OS COLD_TEXT
#endif

extern void *memset(void *dst, int c, size_t n);

/* 16-bit stereo, 48 kHz. Three loops share one pool. Not kept at power-off. */

#define LOOP_N    3
#define SEL_ALL   LOOP_N /* ALT's fourth stop: all loops at once */
#define XFD_N     384u /* 8.0 ms true overlap seam crossfade @ 48 kHz (zero click, zero volume dip) */
#define EDGE_N    192u /* 4.0 ms fallback edge fade when stopping recording directly into Muted */
#define LOOP_EMPTY 0u
#define LOOP_REC   1u
#define LOOP_PLAY  2u
#define LOOP_MUTE  3u

typedef struct {
    uint8_t  state;
    uint8_t  level_cc;
    uint8_t  in_cc;
    float    level;
    float    in_level;
    float    gain;     /* smoothed playback gain (Play <-> Mute & Level changes only) */
    uint32_t start;    /* frame index in the pool */
    uint32_t max_end;  /* exclusive frame ceiling of the allocated pool gap */
    uint32_t length;   /* frames */
    uint32_t pos;
    uint32_t close_at; /* non-zero: keep recording until this length */
    uint32_t top;      /* frame heard at the cycle's top (where its recording met the cycle) */
    uint32_t xf_pos;   /* the old read head, faded out over xf_n frames after a synced jump */
    uint16_t xf_n;
    uint8_t  xf_sub, xf_rev, xf_half;
    uint16_t tail_xfd;     /* current live-tail crossfade frame */
    uint16_t tail_xfd_len; /* non-zero while baking initial 8 ms live tail into [0..tail_xfd_len) */
    float    peak;         /* peak audio amplitude since last looper_take_peaks() */
    uint8_t  was_on;   /* playing (not muted) before stop-all */
    uint8_t  rev;      /* plays backwards (v1.3.46) */
    uint8_t  half;     /* plays at half speed, an octave down (v1.3.46) */
    uint8_t  sub;      /* half speed: 1 on the in-between frame */
    uint8_t  tone_cc[LEQ_BANDS]; /* Bass / Mid / Treble 0..127, 64 = flat */
    float    tone[LEQ_BANDS];    /* the same 0..1, so relative knob turns don't round away */
    leq_t       eq;  /* playback tone, swapped whole with interrupts masked */
    leq_state_t eqz;
} loop_t;

static int16_t *g_pool;
static uint32_t g_pool_frames;
static uint32_t g_used;
static uint32_t g_cycle;
static uint32_t g_cph;   /* phase in the cycle of the frame being (or last) played, 0..g_cycle-1 */
static loop_t   g_loop[LOOP_N];
static uint8_t  g_sel;   /* 0..2, or SEL_ALL */
static uint8_t  g_ready;
static uint8_t  g_restart;
static uint8_t  g_from;
static uint8_t  g_took_back;
static uint8_t  g_clear_arm;
static uint8_t  g_defer; /* 1 = unmute on a short release, 2 = restart on a short release */
static uint32_t g_last_press;

/* v1.6 Usability #2: Momentary Stutter Looper state (rolling SDRAM ring). */
static int16_t *g_stut_buf;
static uint32_t g_stut_wr;
static uint32_t g_stut_start;
static uint32_t g_stut_len;
static uint32_t g_stut_pos;
static uint8_t  g_stut_on;
static float    g_stut_fade;

/* A physical knob setting a stored level without a jump. Until it has caught the stored value,
 * each turn moves the value toward the end being turned to, scaled so knob and value reach that
 * end together (so a loop stored at 100% still turns down at once); once they meet, the knob
 * sets it directly. When the app or MIDI sets the level, or the selection changes, it scales again. */
typedef struct {
    float   last;   /* last reading; < 0 = not read yet */
    uint8_t caught; /* has passed the stored level and now sets it */
} pickup_t;
static pickup_t g_pick[LEQ_BANDS]; /* Bass / Mid / Treble = the selected loop's tone */
static pickup_t g_pick_vol;     /* Volume = the selected loop */

static int any_audio(void) {
    for (int i = 0; i < LOOP_N; i++) {
        if (g_loop[i].state != LOOP_EMPTY && g_loop[i].length > 0u) return 1;
    }
    return 0;
}

static int any_playing(void) {
    for (int i = 0; i < LOOP_N; i++) {
        if (g_loop[i].state == LOOP_PLAY || g_loop[i].state == LOOP_REC) return 1;
    }
    return 0;
}

#if defined(__arm__)
static inline uint32_t irq_save(void) {
    uint32_t pm;
    __asm__ volatile("mrs %0, primask\ncpsid i" : "=r"(pm) :: "memory");
    return pm;
}
static inline void irq_restore(uint32_t pm) {
    if (!pm) __asm__ volatile("cpsie i" ::: "memory");
}
#else /* host unit tests (tests/test_looper.c): no interrupts to mask */
static inline uint32_t irq_save(void) { return 0u; }
static inline void irq_restore(uint32_t pm) { (void)pm; }
#endif

static void reclaim_if_all_empty(void) {
    if (!any_audio()) {
        g_used = 0;
        g_cycle = 0;
        g_cph = 0;
        g_restart = 0;
    }
}

LOOPER_COLD_OS void looper_init(void) {
    memset(g_loop, 0, sizeof(g_loop));
    for (int i = 0; i < LOOP_N; i++) {
        g_loop[i].level = 1.0f;
        g_loop[i].level_cc = 127u;
        g_loop[i].in_level = 1.0f;
        g_loop[i].in_cc = 127u;
        for (int b = 0; b < LEQ_BANDS; b++) {
            g_loop[i].tone_cc[b] = LEQ_FLAT_CC;
            g_loop[i].tone[b] = (float)LEQ_FLAT_CC * (1.0f / 127.0f);
        }
        leq_design(&g_loop[i].eq, g_loop[i].tone_cc);
    }
    for (int b = 0; b < LEQ_BANDS; b++) {
        g_pick[b].last = -1.0f;
        g_pick[b].caught = 0;
    }
    g_pick_vol.last = -1.0f;
    g_pick_vol.caught = 0;
    g_sel = 0;
    g_ready = 0;
    g_used = 0;
    g_cycle = 0;
    g_cph = 0;
    g_restart = g_from = g_took_back = g_clear_arm = g_defer = 0;
    g_last_press = 0;
    g_stut_buf = NULL;
    g_stut_wr = g_stut_start = g_stut_pos = 0u;
    g_stut_len = 12000u; /* 250 ms default */
    g_stut_on = 0u;
    g_stut_fade = 0.0f;
    if (!sdram_ok()) return;
    if (sdram_bytes_free() >= (size_t)(LOOPER_STUTTER_MAX_FRAMES * 4u + 48000u * 4u + 0x10000u)) {
        g_stut_buf = (int16_t *)sdram_alloc((size_t)(LOOPER_STUTTER_MAX_FRAMES * 4u));
        if (g_stut_buf) memset(g_stut_buf, 0, (size_t)(LOOPER_STUTTER_MAX_FRAMES * 4u));
    }
    size_t bytes = sdram_bytes_free() & ~(size_t)3u;
    if (bytes > 0x10000u) bytes -= 0x10000u;
    if (bytes < 48000u * 4u) return;
    g_pool = (int16_t *)sdram_alloc(bytes);
    if (!g_pool) return;
    g_pool_frames = (uint32_t)(bytes / 4u);
    g_used = 0;
    g_ready = 1;
}

int looper_ready(void) { return g_ready; }
int looper_clear_armed(void) { return g_clear_arm; }

static void set_level(int i, uint8_t cc) {
    if (i < 0 || i >= LOOP_N) return;
    g_loop[i].level_cc = cc & 0x7Fu;
    g_loop[i].level = (float)(cc & 0x7Fu) * (1.0f / 127.0f);
}

/* A knob's level, kept unrounded: a scaled pickup moves it in steps far below 1/127. */
static void set_level_f(int i, float v) {
    g_loop[i].level = v;
    g_loop[i].level_cc = (uint8_t)(v * 127.0f + 0.5f);
}

/* Loop i's level set by the app or a MIDI control: Volume picks the selected loop up again. */
static void set_level_cmd(int i, uint8_t cc) {
    if (i == SEL_ALL) {
        for (int k = 0; k < LOOP_N; k++) set_level_cmd(k, cc);
        return;
    }
    if (i < 0 || i >= LOOP_N) return;
    set_level(i, cc);
    if (i == (int)g_sel) g_pick_vol.caught = 0;
}

static inline float clamp01(float x) { return x < 0.0f ? 0.0f : (x > 1.0f ? 1.0f : x); }

/* The value (0..1) a knob turned to `pos` gives a setting stored at `stored`, or < 0 for none.
 * Caught (the knob has met the setting): the knob's position. Not caught: the setting moves the
 * way the knob turns, scaled so both reach that end of travel together; v1.3.41 waited until the
 * knob passed the setting, so a loop at 100 % needed Volume fully clockwise first and every other
 * turn did nothing (user report 2026-12-07). Nothing ever jumps. A first reading, or one far from
 * the last (the knob was turned while it had another job), only learns where the knob is. */
static float pickup_move(pickup_t *k, float pos, float stored) {
    float prev = k->last;
    k->last = pos;
    float d = pos - prev;
    if (prev < 0.0f || d > 0.15f || d < -0.15f) return -1.0f;
    if (k->caught) return pos;
    if ((prev - stored) * (pos - stored) <= 0.0f) { /* reached or passed it */
        k->caught = 1u;
        return pos;
    }
    float v;
    if (d > 0.0f) v = stored + d * (1.0f - stored) / (1.0f - prev); /* prev < pos <= 1 */
    else if (d < 0.0f) v = stored + d * stored / prev;              /* 0 <= pos < prev */
    else return -1.0f;
    v = clamp01(v);
    if (v - pos < 0.004f && pos - v < 0.004f) k->caught = 1u; /* met at the end of travel */
    return v;
}

static void set_in_level(int i, uint8_t cc) {
    if (i == SEL_ALL) {
        for (int k = 0; k < LOOP_N; k++) set_in_level(k, cc);
        return;
    }
    if (i < 0 || i >= LOOP_N) return;
    g_loop[i].in_cc = cc & 0x7Fu;
    g_loop[i].in_level = (float)(cc & 0x7Fu) * (1.0f / 127.0f);
}

LOOPER_COLD_OS static void press_selected(void);

/* Leaving a loop that is still recording closes it first, exactly as a stomp press would (it
 * starts playing on the cycle grid), so a loop never keeps recording once it isn't selected.
 * A double tap (stop all) only counts on the same loop, and Volume picks the new loop up. */
LOOPER_COLD_OS static void select_loop(uint8_t i) {
    if (i > SEL_ALL || i == g_sel) return;
    if (g_sel < LOOP_N && g_loop[g_sel].state == LOOP_REC && g_loop[g_sel].close_at == 0u) press_selected();
    g_defer = 0;
    g_clear_arm = 0;
    g_took_back = 0;
    g_last_press = 0;
    g_pick_vol.caught = 0;
    for (int b = 0; b < LEQ_BANDS; b++) g_pick[b].caught = 0;
    g_sel = i;
}

LOOPER_COLD_OS void looper_select_next(void) {
    select_loop((uint8_t)((g_sel + 1u) % (SEL_ALL + 1u))); /* loop 1, 2, 3, all, loop 1 ... */
}

LOOPER_COLD_OS uint8_t looper_selected(void) { return g_sel; }

LOOPER_COLD_OS void looper_select(uint8_t i) { select_loop(i); }

/* Loop i's tone band set to t (0..1). The filters are designed outside the audio interrupt and
 * swapped in whole; one that was bypassed (flat) starts from silence, not from old state. */
LOOPER_COLD_OS static void put_tone(int i, int band, float t) {
    loop_t *L = &g_loop[i];
    uint8_t cc = (uint8_t)(t * 127.0f + 0.5f);
    L->tone[band] = t;
    if (L->tone_cc[band] == cc) return;
    L->tone_cc[band] = cc;
    leq_t q;
    leq_design(&q, L->tone_cc);
    uint32_t pm = irq_save();
    if (L->eq.flat && !q.flat) {
        for (int b = 0; b < LEQ_BANDS; b++)
            for (int c = 0; c < 2; c++) L->eqz.s[b][c][0] = L->eqz.s[b][c][1] = 0.0f;
    }
    for (int b = 0; b < LEQ_BANDS; b++) L->eq.c[b] = q.c[b];
    L->eq.flat = q.flat;
    irq_restore(pm);
}

/* Like set_level_cmd, for a tone band: its knob picks the selected loop up again. */
LOOPER_COLD_OS static void set_tone_cmd(int i, int band, uint8_t cc) {
    if (i == SEL_ALL) {
        for (int k = 0; k < LOOP_N; k++) set_tone_cmd(k, band, cc);
        return;
    }
    if (i < 0 || i >= LOOP_N || band < 0 || band >= LEQ_BANDS) return;
    put_tone(i, band, (float)(cc & 0x7Fu) * (1.0f / 127.0f));
    if (i == (int)g_sel) g_pick[band].caught = 0;
}

/* Bass / Mid / Treble set the selected loop's tone. With all loops selected they turn that band
 * on every loop that holds audio by the same amount, like Volume does. */
LOOPER_COLD_OS void looper_tone_knob(int band, float pos) {
    if (band < 0 || band >= LEQ_BANDS) return;
    pickup_t *k = &g_pick[band];
    pos = clamp01(pos);
    if (g_sel == SEL_ALL) {
        float prev = k->last;
        k->last = pos;
        float d = pos - prev;
        if (prev < 0.0f || d > 0.15f || d < -0.15f) return;
        for (int i = 0; i < LOOP_N; i++) {
            if (g_loop[i].state != LOOP_EMPTY) put_tone(i, band, clamp01(g_loop[i].tone[band] + d));
        }
        return;
    }
    int i = (int)g_sel;
    float v = pickup_move(k, pos, g_loop[i].tone[band]);
    if (v >= 0.0f) put_tone(i, band, v);
}

/* Volume sets the selected loop's playback level. With all loops selected it turns every loop
 * that holds audio up or down by the same amount, so their balance stays (no pickup needed). */
LOOPER_COLD_OS void looper_sel_knob(float pos) {
    pos = clamp01(pos);
    if (g_sel == SEL_ALL) {
        float prev = g_pick_vol.last;
        g_pick_vol.last = pos;
        float d = pos - prev;
        /* first reading, or the knob moved while it had another job: only learn where it is */
        if (prev < 0.0f || d > 0.15f || d < -0.15f) return;
        for (int k = 0; k < LOOP_N; k++) {
            loop_t *L = &g_loop[k];
            if (L->state == LOOP_EMPTY) continue;
            L->level = clamp01(L->level + d);
            L->level_cc = (uint8_t)(L->level * 127.0f + 0.5f);
        }
        return;
    }
    int i = (int)g_sel;
    float v = pickup_move(&g_pick_vol, pos, g_loop[i].level);
    if (v >= 0.0f) set_level_f(i, v);
}

LOOPER_COLD_OS static uint32_t round_cycle(uint32_t n) {
    if (g_cycle == 0u) return n < 48u ? 48u : n;
    uint32_t q = (n + g_cycle / 2u) / g_cycle;
    if (q < 1u) q = 1u;
    uint32_t frames = q * g_cycle;
    uint32_t end = g_loop[g_sel].max_end ? g_loop[g_sel].max_end : g_pool_frames;
    uint32_t room = (end > g_loop[g_sel].start) ? (end - g_loop[g_sel].start) : 0u;
    if (frames > room) {
        frames = (room / g_cycle) * g_cycle;
        if (frames < g_cycle) frames = 0;
    }
    return frames;
}

static inline float looper_abs(float x) { return x < 0.0f ? -x : x; }

static inline int16_t looper_q15(float x) {
    int32_t s = (int32_t)(x * 32767.0f);
    if (s > 32767) s = 32767;
    if (s < -32768) s = -32768;
    return (int16_t)s;
}

/* C1-smooth cubic ramp 0 -> 1 (zero slope at both ends, eliminating seam clicks). */
static inline float smoothstep_u(uint32_t k, uint32_t n) {
    if (n == 0u || k >= n) return 1.0f;
    float t = (float)k * (1.0f / (float)n);
    return t * t * (3.0f - 2.0f * t);
}

/* Fallback 4 ms C1 edge fade-in/fade-out baked directly into SDRAM when a loop is
 * stopped into Muted before its 8 ms live continuation tail could be crossfaded in. */
LOOPER_COLD_OS static void looper_fade_edges(loop_t *L) {
    if (!g_pool || L->length < 16u) return;
    uint32_t n = L->length / 4u;
    if (n > EDGE_N) n = EDGE_N;
    for (uint32_t k = 0; k < n; k++) {
        float w = smoothstep_u(k, n);
        uint32_t head = (L->start + k) * 2u;
        uint32_t tail = (L->start + L->length - 1u - k) * 2u;
        g_pool[head]      = (int16_t)((float)g_pool[head]      * w);
        g_pool[head + 1u] = (int16_t)((float)g_pool[head + 1u] * w);
        g_pool[tail]      = (int16_t)((float)g_pool[tail]      * w);
        g_pool[tail + 1u] = (int16_t)((float)g_pool[tail + 1u] * w);
    }
}

/* Sync (#151). A loop whose length is a whole number of cycles stays in time with the cycle:
 * its frame `top` is heard on the cycle's top. Recording meets the cycle wherever it starts,
 * so `top` is the frame the cycle wrapped on while it recorded. Reversed and half speed loops
 * keep their tops on the cycle's tops too. Each step moves T (the frame heard, x2 at half speed)
 * by one, so the rule holds by itself once set:
 *   forward  pos      = top + phase        reverse  pos      = top - 1 - phase
 *   half     2pos+sub = 2top + phase       half rev 2pos-sub = 2top - 2 - phase   (mod cycle) */
static int synced(const loop_t *L) {
    return g_cycle != 0u && L->length != 0u && (L->length % g_cycle) == 0u;
}

/* Moves a synced loop's read head to where its mode plays in time on the next frame, as near
 * as it can to what it reads now (was_rev / was_half = how it read until now). fade: while
 * heard, the old head fades out over 8 ms so the jump can't click. Interrupts masked. */
LOOPER_COLD_OS static void loop_align(loop_t *L, uint8_t was_rev, uint8_t was_half, int fade) {
    if (!synced(L)) return;
    int32_t c = (int32_t)g_cycle, n = (int32_t)L->length, n2 = 2 * n;
    int32_t ph = (int32_t)((g_cph + 1u) % g_cycle);
    int32_t top = (int32_t)L->top, p = (int32_t)L->pos, s = L->sub ? 1 : 0;
    int32_t cur2 = !was_half ? 2 * p : (was_rev ? 2 * p - s : 2 * p + s);
    cur2 = ((cur2 % n2) + n2) % n2;                       /* the frame heard now, x2 */
    int32_t ref, want, per;
    if (L->half) { ref = cur2; per = n2; want = L->rev ? 2 * top - 2 - ph : 2 * top + ph; }
    else         { ref = cur2 / 2; per = n; want = L->rev ? top - 1 - ph : top + ph; }
    int32_t d = ((want - ref) % c + c) % c;
    if (d > c / 2) d -= c;                                /* the nearest place that is in time */
    int32_t u = ((ref + d) % per + per) % per;
    if (fade && L->gain > 0.0001f) {
        L->xf_pos = L->pos;
        L->xf_sub = L->sub;
        L->xf_rev = was_rev;
        L->xf_half = was_half;
        L->xf_n = (uint16_t)XFD_N;
    }
    if (!L->half)    { L->pos = (uint32_t)u; L->sub = 0; }
    else if (L->rev) { L->pos = (uint32_t)(((u + 1) >> 1) % n); L->sub = (uint8_t)(u & 1); }
    else             { L->pos = (uint32_t)(u >> 1); L->sub = (uint8_t)(u & 1); }
}

/* Stopped before its seam was baked: fade its edges instead, and line up its modes now. */
LOOPER_COLD_OS static void seam_cut(loop_t *L) {
    looper_fade_edges(L);
    uint32_t pm = irq_save();
    L->tail_xfd_len = 0;
    if (L->rev | L->half) loop_align(L, 0u, 0u, 0);
    irq_restore(pm);
}

/* A new take starts from scratch: forward, normal speed, flat tone, full level. Nothing set on
 * this loop before, or on another loop, carries over (user report 2026-12-09). The record level
 * (In) is kept: it shapes the recording itself and is set before recording. Not while heard. */
LOOPER_COLD_OS static void loop_fresh(int i) {
    loop_t *L = &g_loop[i];
    L->rev = L->half = L->sub = 0;
    L->xf_n = 0;
    set_level(i, 127u);
    for (int b = 0; b < LEQ_BANDS; b++) {
        L->tone_cc[b] = LEQ_FLAT_CC;
        L->tone[b] = (float)LEQ_FLAT_CC * (1.0f / 127.0f);
    }
    leq_design(&L->eq, L->tone_cc);
    memset(&L->eqz, 0, sizeof L->eqz);
    if (i == (int)g_sel) { /* the knobs pick the fresh values up without a jump */
        g_pick_vol.caught = 0;
        for (int b = 0; b < LEQ_BANDS; b++) g_pick[b].caught = 0;
    }
}

/* Select the largest free contiguous frame gap in [0, g_pool_frames) not occupied by other loops.
 * Prevents monotonic SDRAM pool fragmentation when loops are repeatedly cleared and re-recorded. */
LOOPER_COLD_OS static void looper_find_gap(int skip_i, uint32_t *out_start, uint32_t *out_end) {
    uint32_t seg_s[LOOP_N], seg_e[LOOP_N];
    int n = 0;
    uint32_t pm = irq_save();
    for (int k = 0; k < LOOP_N; k++) {
        if (k == skip_i) continue;
        uint8_t st = g_loop[k].state;
        uint32_t len = g_loop[k].length;
        if (st == LOOP_EMPTY || (st != LOOP_REC && len == 0u)) continue;
        uint32_t s = g_loop[k].start;
        uint32_t e;
        if (st == LOOP_REC) {
            uint32_t limit = g_loop[k].max_end ? g_loop[k].max_end : g_pool_frames;
            if (limit > g_pool_frames) limit = g_pool_frames;
            if (g_loop[k].close_at > 0u) {
                uint32_t want = (g_loop[k].close_at > len) ? g_loop[k].close_at : len;
                uint32_t room = (limit > s) ? (limit - s) : 0u;
                e = (want >= room) ? limit : (s + want);
            } else {
                e = limit;
            }
        } else {
            uint32_t room = (g_pool_frames > s) ? (g_pool_frames - s) : 0u;
            e = (len >= room) ? g_pool_frames : (s + len);
        }
        if (e > g_pool_frames) e = g_pool_frames;
        if (e <= s) continue;
        int j = n++;
        while (j > 0 && seg_s[j - 1] > s) {
            seg_s[j] = seg_s[j - 1];
            seg_e[j] = seg_e[j - 1];
            j--;
        }
        seg_s[j] = s;
        seg_e[j] = e;
    }
    irq_restore(pm);
    uint32_t best_s = 0u, best_e = 0u, cur = 0u;
    for (int k = 0; k < n; k++) {
        if (seg_s[k] > cur && (seg_s[k] - cur) > (best_e - best_s)) {
            best_s = cur;
            best_e = seg_s[k];
        }
        if (seg_e[k] > cur) cur = seg_e[k];
    }
    if (g_pool_frames > cur && (g_pool_frames - cur) > (best_e - best_s)) {
        best_s = cur;
        best_e = g_pool_frames;
    }
    *out_start = best_s;
    *out_end = best_e;
}

LOOPER_COLD_OS static void start_rec(int i) {
    loop_t *L = &g_loop[i];
    uint32_t gap_s = 0u, gap_e = 0u;
    looper_find_gap(i, &gap_s, &gap_e);
    uint32_t min_gap = g_cycle ? g_cycle : 48u;
    if (gap_e <= gap_s || (gap_e - gap_s) < min_gap) return;
    loop_fresh(i);
    uint32_t pm = irq_save();
    /* Its first frame is the next one: the cycle's top is that many frames in. */
    L->top = g_cycle ? (g_cycle - (g_cph + 1u) % g_cycle) % g_cycle : 0u;
    L->xf_n = 0;
    L->state = LOOP_REC;
    L->start = gap_s;
    L->max_end = gap_e;
    L->length = 0;
    L->pos = 0;
    L->close_at = 0;
    L->tail_xfd = 0;
    L->tail_xfd_len = 0;
    L->gain = 0.0f;
    L->peak = 0.0f;
    irq_restore(pm);
}

__attribute__((optimize("Os", "fast-math")))
static void finish_rec(int i, uint32_t length) {
    loop_t *L = &g_loop[i];
    if (length < 48u) {
        uint32_t pm = irq_save();
        if (L->state != LOOP_REC) { irq_restore(pm); return; }
        L->state = LOOP_EMPTY;
        L->max_end = 0;
        L->length = 0;
        L->close_at = 0;
        L->tail_xfd = 0;
        L->tail_xfd_len = 0;
        L->peak = 0.0f;
        irq_restore(pm);
        reclaim_if_all_empty();
        return;
    }

    uint32_t max_n = length / 4u;
    if (max_n > XFD_N) max_n = XFD_N;

    /* Atomically close recording against the 48 kHz SAI1 audio ISR so L->pos, L->length,
     * and L->tail_xfd_len are always 100% in sync when playback begins on frame 0! */
    uint32_t pm = irq_save();
    if (L->state != LOOP_REC) { irq_restore(pm); return; }
    uint32_t recorded = L->length;
    L->length = length;
    /* A take trimmed back to the cycle grid (a late press) has run on past its end: it goes on
     * from there, so it stays where it was played against the cycle. */
    L->pos = (recorded - length) % length;
    L->sub = 0;
    L->max_end = 0;
    L->close_at = 0;
    if (L->start + length > g_used) g_used = L->start + length;
    if (g_cycle == 0u) {
        g_cycle = length;
        g_cph = length - 1u; /* the next frame is the cycle's top */
        L->top = 0;
    }
    if (recorded > length && g_pool && max_n >= 16u) {
        L->tail_xfd = 0;
        L->tail_xfd_len = 0;
        L->state = LOOP_MUTE; /* runs on silently, in time, while the tail is crossfaded in */
        loop_align(L, 0u, 0u, 0);
        irq_restore(pm);
        uint32_t extra = recorded - length;
        uint32_t n = extra < max_n ? extra : max_n;
        for (uint32_t k = 0; k < n; k++) {
            float w = smoothstep_u(k, n);
            float iw = 1.0f - w;
            uint32_t dst = (L->start + k) * 2u;
            uint32_t src = (L->start + length + k) * 2u;
            g_pool[dst]      = (int16_t)((float)g_pool[src]      * iw + (float)g_pool[dst]      * w);
            g_pool[dst + 1u] = (int16_t)((float)g_pool[src + 1u] * iw + (float)g_pool[dst + 1u] * w);
        }
        pm = irq_save();
        L->state = LOOP_PLAY;
        irq_restore(pm);
    } else {
        L->tail_xfd = 0;
        L->tail_xfd_len = (uint16_t)max_n;
        L->state = LOOP_PLAY;
        irq_restore(pm);
    }
}

LOOPER_COLD_OS static void stop_all(void);
LOOPER_COLD_OS static void restart_all(void);
LOOPER_COLD_OS static void set_mode(int i, int which, uint8_t b);
LOOPER_COLD_OS static void stop_one(int i);

/* Stops every loop; one still recording (closing on the cycle grid) stops where it is. */
LOOPER_COLD_OS static void stop_everything(void) {
    for (int i = 0; i < LOOP_N; i++) {
        if (g_loop[i].state == LOOP_REC) stop_one(i);
    }
    stop_all();
}

/* Starts every loop that holds audio, together from the top. */
LOOPER_COLD_OS static void play_all(void) {
    for (int i = 0; i < LOOP_N; i++) g_loop[i].was_on = 1u;
    restart_all();
}

LOOPER_COLD_OS static void press_selected(void) {
    if (!g_ready) return;
    if (g_sel == SEL_ALL) { /* stop them all, or start them all */
        if (any_playing()) stop_everything();
        else if (any_audio()) play_all();
        return;
    }
    loop_t *L = &g_loop[g_sel];
    if (L->state == LOOP_EMPTY) {
        start_rec(g_sel);
    } else if (L->state == LOOP_REC) {
        uint32_t pm = irq_save();
        uint32_t target = 0u;
        int do_finish = 0, do_reclaim = 0;
        if (L->state == LOOP_REC) {
            target = round_cycle(L->length);
            if (target == 0u) {
                L->state = LOOP_EMPTY;
                L->max_end = 0;
                L->length = 0;
                L->close_at = 0;
                do_reclaim = 1;
            } else if (L->length >= target) {
                do_finish = 1;
            } else {
                L->close_at = target;
                L->max_end = L->start + target;
            }
        }
        irq_restore(pm);
        if (do_finish) finish_rec(g_sel, target);
        else if (do_reclaim) reclaim_if_all_empty();
    } else if (L->state == LOOP_PLAY) {
        L->state = LOOP_MUTE;
    } else if (L->state == LOOP_MUTE) {
        L->state = LOOP_PLAY;
    }
}

static void undo_press(void) {
    if (g_sel == SEL_ALL) return;
    loop_t *L = &g_loop[g_sel];
    if (g_from == LOOP_EMPTY && L->state == LOOP_REC) {
        uint32_t pm = irq_save();
        int cleared = 0;
        if (L->state == LOOP_REC) {
            L->state = LOOP_EMPTY;
            L->max_end = 0;
            L->length = 0;
            L->close_at = 0;
            cleared = 1;
        }
        irq_restore(pm);
        if (cleared) reclaim_if_all_empty();
    } else if (g_from == LOOP_PLAY && L->state == LOOP_MUTE) {
        L->state = LOOP_PLAY;
    } else if (g_from == LOOP_MUTE && L->state == LOOP_PLAY) {
        L->state = LOOP_MUTE;
    }
}

LOOPER_COLD_OS static void clear_loop(int i) {
    if (i == SEL_ALL) {
        for (int k = 0; k < LOOP_N; k++) clear_loop(k);
        return;
    }
    if (i < 0 || i >= LOOP_N) return;
    loop_t *L = &g_loop[i];
    uint32_t pm = irq_save();
    L->state = LOOP_EMPTY;
    L->max_end = 0;
    L->length = 0;
    L->pos = 0;
    L->close_at = 0;
    L->tail_xfd = 0;
    L->tail_xfd_len = 0;
    L->xf_n = 0;
    L->gain = 0.0f;
    L->peak = 0.0f;
    uint32_t top = 0;
    for (int k = 0; k < LOOP_N; k++) {
        if (g_loop[k].state != LOOP_EMPTY && g_loop[k].start + g_loop[k].length > top)
            top = g_loop[k].start + g_loop[k].length;
    }
    g_used = top;
    irq_restore(pm);
    loop_fresh(i);
    reclaim_if_all_empty();
}

static void clear_selected(void) { clear_loop((int)g_sel); }

LOOPER_COLD_OS static void stop_all(void) {
    for (int i = 0; i < LOOP_N; i++) {
        g_loop[i].was_on = (g_loop[i].state == LOOP_PLAY) ? 1u : 0u;
        if (g_loop[i].state == LOOP_PLAY || g_loop[i].state == LOOP_MUTE) {
            if (g_loop[i].tail_xfd_len > 0u) seam_cut(&g_loop[i]);
            /* Ramp gain smoothly to 0 in looper_sample instead of hard-cutting (zero click!). */
            g_loop[i].state = LOOP_MUTE;
        }
    }
    g_restart = 1u;
}

/* Every loop from the top as heard, together: a synced loop from its own top, so loops recorded
 * part-way into the cycle come back exactly where they were played (#151). */
LOOPER_COLD_OS static void restart_all(void) {
    uint32_t pm = irq_save();
    if (g_cycle) g_cph = g_cycle - 1u; /* the next frame is the cycle's top */
    for (int i = 0; i < LOOP_N; i++) {
        loop_t *L = &g_loop[i];
        if (L->length == 0u || L->state == LOOP_EMPTY) continue;
        L->sub = 0;
        L->xf_n = 0;
        if (synced(L)) {
            L->pos = L->top;
            loop_align(L, 0u, 0u, 0);
        } else {
            L->pos = L->rev ? L->length - 1u : 0u;
        }
        L->gain = 0.0f;
        if (L->was_on) L->state = LOOP_PLAY;
        else L->state = LOOP_MUTE;
    }
    g_restart = 0;
    irq_restore(pm);
}

LOOPER_COLD_OS static void press_now(void) {
    g_defer = 0;
    if (g_restart) {
        restart_all();
        return;
    }
    press_selected();
}

LOOPER_COLD_OS static void stop_one(int i) {
    if (i < 0 || i > SEL_ALL) i = (int)g_sel;
    if (i == SEL_ALL) {
        stop_everything();
        return;
    }
    loop_t *L = &g_loop[i];
    if (L->state == LOOP_REC) {
        uint32_t n = L->length;
        if (g_cycle && n >= g_cycle) n = (n / g_cycle) * g_cycle;
        if (n >= 48u) {
            finish_rec(i, n);
            if (g_loop[i].tail_xfd_len > 0u) seam_cut(&g_loop[i]);
            g_loop[i].state = LOOP_MUTE;
        } else {
            uint32_t pm = irq_save();
            int cleared = 0;
            if (L->state == LOOP_REC) {
                L->state = LOOP_EMPTY;
                L->max_end = 0;
                L->length = 0;
                L->close_at = 0;
                cleared = 1;
            }
            irq_restore(pm);
            if (cleared) reclaim_if_all_empty();
        }
    } else if (L->state == LOOP_PLAY) {
        L->state = LOOP_MUTE;
    }
}

LOOPER_COLD_OS void looper_stomp_press(uint32_t tick) {
    if (!g_ready) return;
    if (g_restart) {
        /* A hold must not play the stopped loops. A short release restarts them. */
        g_defer = 2u;
        g_from = LOOP_MUTE;
        g_took_back = 0;
        g_clear_arm = 0;
        g_last_press = tick;
        return;
    }
    if (g_sel == SEL_ALL) {
        /* All loops: a tap stops them all (the next one starts them again), a hold of 1..3 s
         * clears them all. Starting is left to the release, so a hold never plays them. */
        g_from = LOOP_MUTE;
        g_took_back = 0;
        g_clear_arm = 0;
        g_last_press = tick;
        g_defer = 0;
        if (any_playing()) stop_everything();
        else if (any_audio()) g_defer = 3u;
        return;
    }
    if (g_last_press != 0u && (uint32_t)(tick - g_last_press) <= 50u &&
        (g_from == LOOP_PLAY || g_from == LOOP_MUTE) && any_audio()) {
        if (g_defer == 1u) g_defer = 0;
        undo_press();
        stop_all();
        g_from = LOOP_EMPTY;
        g_took_back = 0;
        g_clear_arm = 0;
        g_defer = 0;
        g_last_press = tick;
        return;
    }
    g_from = g_loop[g_sel].state;
    g_took_back = 0;
    g_clear_arm = 0;
    g_last_press = tick;
    if (g_from == LOOP_MUTE) {
        g_defer = 1u;
        return;
    }
    g_defer = 0;
    press_selected();
}

void looper_stomp_hold(uint32_t ticks) {
    if (!g_ready || g_took_back) return;
    if (ticks < 100u) return;
    if (g_sel == SEL_ALL && !any_audio()) return; /* nothing to clear */
    if (g_defer) {
        g_defer = 0;
        g_took_back = 1u;
        g_clear_arm = 1u;
        return;
    }
    if (g_from == LOOP_REC) {
        g_clear_arm = 1u;
        g_took_back = 1u;
        return;
    }
    if (g_from == LOOP_EMPTY) undo_press();
    /* A mute from this press stays muted. Taking it back would play the loop during the hold. */
    g_took_back = 1u;
    g_clear_arm = 1u;
}

void looper_stomp_release(uint32_t ticks) {
    if (!g_ready) return;
    if (g_clear_arm && ticks >= 100u && ticks < 300u) {
        clear_selected();
    } else if (ticks < 100u && g_defer == 1u) {
        g_loop[g_sel].state = LOOP_PLAY;
    } else if (ticks < 100u && g_defer == 2u) {
        restart_all();
    } else if (ticks < 100u && g_defer == 3u) {
        play_all();
    }
    g_defer = 0;
    g_clear_arm = 0;
    g_took_back = 0;
}

/* A key or MIDI button for one loop: selects it and taps the stomp on it (empty: record,
 * recording: play, playing: mute, muted: play; tapped twice quickly: stop all). */
LOOPER_COLD_OS static void tap_loop(int i, uint32_t now) {
    if (i < 0 || i > SEL_ALL) return;
    select_loop((uint8_t)i);
    looper_stomp_press(now);
    looper_stomp_release(0u);
}

/* Clearing the selected loop also drops a hold that was about to clear it. */
LOOPER_COLD_OS static void clear_one(int i) {
    if (i < 0 || i > SEL_ALL) i = (int)g_sel;
    if (i == (int)g_sel || i == SEL_ALL) g_defer = g_clear_arm = g_took_back = 0;
    clear_loop(i);
}

void looper_stomp_to_tuner(void) {
    if (g_sel < LOOP_N && g_from == LOOP_PLAY && g_loop[g_sel].state == LOOP_MUTE) g_loop[g_sel].state = LOOP_PLAY;
    if (g_sel < LOOP_N && g_from == LOOP_EMPTY && g_loop[g_sel].state == LOOP_REC) undo_press();
    g_defer = 0;
    g_clear_arm = 0;
    g_took_back = 0;
}

LOOPER_COLD_OS void looper_cmd(uint8_t op, uint8_t a, uint8_t b, uint32_t now) {
    if (!g_ready && op != 6u) return;
    switch (op) {
    case 1: select_loop(a); break;
    case 2: press_now(); break;
    case 3: clear_one(-1); break;
    case 4: stop_all(); break;
    case 5: set_level_cmd(a <= SEL_ALL ? (int)a : (int)g_sel, b); break;
    case 6: looper_send_state(); break;
    case 7: stop_one((int)a); break;
    case 8: set_in_level(a <= SEL_ALL ? (int)a : (int)g_sel, b); break;
    case 9: tap_loop((int)a, now); break;
    case 10: clear_one((int)a); break;
    case 11: case 12: case 13: set_tone_cmd(a <= SEL_ALL ? (int)a : (int)g_sel, (int)op - 11, b); break;
    case 14: case 15: set_mode(a <= SEL_ALL ? (int)a : (int)g_sel, (int)op - 14, b); break;
    default: break;
    }
}

/* Loop i's playback mode `which` (0 = reverse, 1 = half speed): b = 0 off, 1 on, 2 flip. With all
 * loops, a flip turns it on for every loop holding audio unless all of them already have it. */
static uint8_t *mode_of(loop_t *L, int which) { return which ? &L->half : &L->rev; }

LOOPER_COLD_OS static void set_mode(int i, int which, uint8_t b) {
    if (which < 0 || which > 1) return;
    if (i == SEL_ALL) {
        if (b >= 2u) b = looper_mode_on(SEL_ALL, which) == 2 ? 0u : 1u;
        for (int k = 0; k < LOOP_N; k++) /* every loop holding audio, like the knobs */
            if (g_loop[k].state != LOOP_EMPTY) set_mode(k, which, b);
        return;
    }
    if (i < 0 || i >= LOOP_N) return;
    loop_t *L = &g_loop[i];
    uint8_t *m = mode_of(L, which);
    uint8_t v = (b >= 2u) ? (uint8_t)!*m : (uint8_t)(b != 0u);
    if (v == *m) return;
    uint32_t pm = irq_save();
    uint8_t was_rev = L->rev, was_half = L->half;
    *m = v;
    if (L->tail_xfd_len > 0u) {
        /* Still playing forward while its seam is baked: it lines up when that ends. */
    } else if (synced(L) && (L->state == LOOP_PLAY || L->state == LOOP_MUTE)) {
        loop_align(L, was_rev, was_half, 1); /* in time with the cycle at once (#151) */
    } else if (which == 1) {
        L->sub = 0;
    }
    irq_restore(pm);
}

/* 1 if loop i plays with mode `which` on; i = SEL_ALL: 2 if every loop holding audio has it,
 * 1 if some do, 0 if none (or none holds audio). */
LOOPER_COLD_OS int looper_mode_on(int i, int which) {
    if (which < 0 || which > 1) return 0;
    if (i == SEL_ALL) {
        int with = 0, n = 0;
        for (int k = 0; k < LOOP_N; k++) {
            if (g_loop[k].state == LOOP_EMPTY) continue;
            n++;
            with += *mode_of(&g_loop[k], which) ? 1 : 0;
        }
        return with == 0 ? 0 : (with == n ? 2 : 1);
    }
    if (i < 0 || i >= LOOP_N) return 0;
    return *mode_of(&g_loop[i], which) ? 1 : 0;
}

/* ALT held in Looper mode: Bass (knob 0) sets the selected loop's direction, Mid (knob 1) its
 * speed. Turned back (counter-clockwise) by 8 % of its travel: reverse / half speed; turned up:
 * forward / normal. Each step re-anchors, so turning back and forth flips it back and forth.
 * The knob's own job (tone) only learns where the knob went, so nothing jumps after ALT. */
static float g_alt_anchor[2] = { -1.0f, -1.0f };

LOOPER_COLD_OS void looper_alt_begin(float bass, float mid) {
    g_alt_anchor[0] = bass;
    g_alt_anchor[1] = mid;
}

LOOPER_COLD_OS int looper_alt_turn(int knob, float pos) {
    if (knob < 0 || knob > 1 || g_alt_anchor[knob] < 0.0f) return 0;
    g_pick[knob].last = pos;
    g_pick[knob].caught = 0;
    float d = pos - g_alt_anchor[knob];
    if (d < 0.08f && d > -0.08f) return 0;
    g_alt_anchor[knob] = pos;
    set_mode((int)g_sel, knob, d < 0.0f ? 1u : 0u);
    looper_send_state();
    return 1;
}

int looper_loop_on(int i) {
    if (i == SEL_ALL) return any_playing();
    if (i < 0 || i >= LOOP_N) return 0;
    return g_loop[i].state == LOOP_REC || g_loop[i].state == LOOP_PLAY;
}

static void send_sysex(const uint8_t *msg, int n);

LOOPER_COLD_OS void looper_send_state(void) {
    uint8_t msg[40];
    int k = 0;
    msg[k++] = 0xF0; msg[k++] = 0x7D; msg[k++] = 0x4E; msg[k++] = 0x32; msg[k++] = 0x5C;
    msg[k++] = g_sel & 3u;
    uint32_t active = 0u;
    for (int i = 0; i < LOOP_N; i++) {
        if (g_loop[i].state != LOOP_EMPTY) active += g_loop[i].length;
    }
    uint32_t pct = g_pool_frames ? (active * 100u) / g_pool_frames : 0u;
    if (pct > 127u) pct = 127u;
    msg[k++] = (uint8_t)pct;
    msg[k++] = g_restart;
    for (int i = 0; i < LOOP_N; i++) {
        uint32_t tenths = g_loop[i].length / 4800u;
        if (tenths > 16383u) tenths = 16383u;
        msg[k++] = g_loop[i].state & 7u;
        msg[k++] = g_loop[i].level_cc & 0x7Fu;
        msg[k++] = (uint8_t)(tenths & 0x7Fu);
        msg[k++] = (uint8_t)((tenths >> 7) & 0x7Fu);
    }
    for (int i = 0; i < LOOP_N; i++) msg[k++] = g_loop[i].in_cc & 0x7Fu;
    for (int i = 0; i < LOOP_N; i++)
        for (int b = 0; b < LEQ_BANDS; b++) msg[k++] = g_loop[i].tone_cc[b] & 0x7Fu; /* v1.3.41 */
    for (int i = 0; i < LOOP_N; i++) /* v1.3.46: bit 0 reverse, bit 1 half speed */
        msg[k++] = (uint8_t)((g_loop[i].rev ? 1u : 0u) | (g_loop[i].half ? 2u : 0u));
    msg[k++] = 0xF7;
    send_sysex(msg, k);
}

static void send_sysex(const uint8_t *msg, int n) { usb_midi_send_sysex(msg, n); }

void looper_take_peaks(float pk[3]) {
    for (int i = 0; i < LOOP_N; i++) {
        pk[i] = g_loop[i].peak;
        g_loop[i].peak = 0.0f;
    }
}

__attribute__((section(".itcm")))
/* Reads the frame (pos, sub) of loop L as its mode reads it; returns the frame after it. */
static inline uint32_t head_read(const loop_t *L, uint32_t pos, uint8_t sub, uint8_t rev,
                                 uint8_t half, float *l, float *r) {
    uint32_t idx = (L->start + pos) * 2u;
    float sl = (float)g_pool[idx]      * (1.0f / 32768.0f);
    float sr = (float)g_pool[idx + 1u] * (1.0f / 32768.0f);
    uint32_t next = rev ? (pos ? pos - 1u : L->length - 1u) : (pos + 1u < L->length ? pos + 1u : 0u);
    if (half && sub) { /* the frame halfway to the next one */
        uint32_t j = (L->start + next) * 2u;
        sl = 0.5f * (sl + (float)g_pool[j]      * (1.0f / 32768.0f));
        sr = 0.5f * (sr + (float)g_pool[j + 1u] * (1.0f / 32768.0f));
    }
    *l = sl;
    *r = sr;
    return next;
}

void looper_sample(float *l, float *r) {
    if (!g_ready || !l || !r) return;
    if (g_cycle && ++g_cph >= g_cycle) g_cph = 0;
    float in_l = *l, in_r = *r;
    float add_l = 0.0f, add_r = 0.0f;
    for (int i = 0; i < LOOP_N; i++) {
        loop_t *L = &g_loop[i];
        if (L->state == LOOP_REC) {
            float rl = in_l * L->in_level;
            float rr = in_r * L->in_level;
            float p_rec = looper_abs(rl);
            float pr = looper_abs(rr);
            if (pr > p_rec) p_rec = pr;
            if (p_rec > L->peak) L->peak = p_rec;

            if (L->close_at && L->length >= L->close_at) {
                finish_rec(i, L->close_at);
                continue;
            }
            uint32_t limit = L->max_end ? L->max_end : g_pool_frames;
            if (L->start + L->length < limit) {
                uint32_t p = L->start + L->length;
                g_pool[p * 2u]      = looper_q15(rl);
                g_pool[p * 2u + 1u] = looper_q15(rr);
                L->length++;
            }
            if (L->close_at && L->length >= L->close_at) finish_rec(i, L->close_at);
            else if (L->start + L->length >= limit) {
                uint32_t n = L->length;
                if (g_cycle) n = (n / g_cycle) * g_cycle;
                finish_rec(i, n);
            }
            continue;
        }
        if (L->length == 0u || (L->state != LOOP_PLAY && L->state != LOOP_MUTE)) continue;
        float tgt = (L->state == LOOP_PLAY) ? L->level : 0.0f;
        L->gain += (tgt - L->gain) * (1.0f / 96.0f);
        /* Reverse / half speed wait until the seam is baked (the first 8 ms after recording). */
        int moded = (L->tail_xfd_len == 0u);
        int realign = 0;
        float sl, sr;
        uint32_t next = head_read(L, L->pos, L->sub, (uint8_t)(moded && L->rev),
                                  (uint8_t)(moded && L->half), &sl, &sr);
        if (L->xf_n) { /* a synced jump: the old head fades out */
            float ol, orr;
            uint32_t on = head_read(L, L->xf_pos, L->xf_sub, L->xf_rev, L->xf_half, &ol, &orr);
            float w = smoothstep_u(XFD_N - L->xf_n, XFD_N);
            sl = ol + w * (sl - ol);
            sr = orr + w * (sr - orr);
            if (L->xf_half) L->xf_sub ^= 1u;
            if (!L->xf_half || !L->xf_sub) L->xf_pos = on;
            L->xf_n--;
        }
        float out_l, out_r;
        if (L->tail_xfd_len > 0u && L->state == LOOP_PLAY) {
            uint32_t idx = (L->start + L->pos) * 2u;
            uint32_t k = L->tail_xfd;
            float w = smoothstep_u(k, L->tail_xfd_len);
            float iw = 1.0f - w;
            /* Bake the natural live continuation tail into SDRAM [0..tail_xfd_len) so every
             * subsequent loop wrap is 100% sample-continuous with zero dip and zero click! */
            float bl = iw * (in_l * L->in_level) + w * sl;
            float br = iw * (in_r * L->in_level) + w * sr;
            g_pool[idx]      = looper_q15(bl);
            g_pool[idx + 1u] = looper_q15(br);
            /* On pass 1, live guitar (in_l/in_r) is already playing at unity, so only add w * old. */
            out_l = (w * sl) * L->gain;
            out_r = (w * sr) * L->gain;
            L->tail_xfd++;
            if (L->tail_xfd >= L->tail_xfd_len) {
                L->tail_xfd_len = 0u;
                realign = (L->rev | L->half) != 0u; /* modes set: now line them up (#151) */
            }
        } else {
            out_l = sl * L->gain;
            out_r = sr * L->gain;
        }
        if (!L->eq.flat) leq_run(&L->eq, &L->eqz, &out_l, &out_r);
        add_l += out_l;
        add_r += out_r;
        if (L->state == LOOP_PLAY) {
            float p_out = looper_abs(out_l);
            float pr = looper_abs(out_r);
            if (pr > p_out) p_out = pr;
            if (p_out > L->peak) L->peak = p_out;
        }
        if (moded && L->half) {
            L->sub ^= 1u;
            if (L->sub) continue; /* stay on this frame for the in-between one */
        }
        L->pos = next;
        if (realign) loop_align(L, 0u, 0u, 1);
    }
    *l = in_l + add_l;
    *r = in_r + add_r;
}

static int looper_is_active(void) {
    if (!g_ready) return 0;
    if (g_cycle != 0u) return 1;
    for (int i = 0; i < LOOP_N; i++) {
        uint8_t st = g_loop[i].state;
        if (st == LOOP_REC) return 1;
        if (g_loop[i].length != 0u && (st == LOOP_PLAY || st == LOOP_MUTE)) return 1;
    }
    return 0;
}

void looper_process_block(float *l, float *r, int n) {
    if (!looper_is_active() || !l || !r) return;
    for (int i = 0; i < n; i++) looper_sample(&l[i], &r[i]);
}

int looper_stutter_active(void) {
    return (g_stut_on != 0u || g_stut_fade > 0.001f) ? 1 : 0;
}

LOOPER_COLD_OS void looper_stutter_set(int active, uint16_t bpm_x10) {
    uint32_t pm = irq_save();
    if (active && !g_stut_on && g_stut_buf) {
        /* 1/2-beat slice synced to BPM (fallback 120 BPM = 250 ms), clamped to 100..500 ms. */
        uint32_t bx10 = (bpm_x10 >= 400u && bpm_x10 <= 3000u) ? (uint32_t)bpm_x10 : 1200u;
        uint32_t len = (48000u * 300u) / bx10; /* 0.5 beat = 30 / BPM seconds */
        while (len > LOOPER_STUTTER_MAX_FRAMES) len >>= 1;
        while (len < LOOPER_STUTTER_MIN_FRAMES) len <<= 1;
        if (len > LOOPER_STUTTER_MAX_FRAMES) len = LOOPER_STUTTER_MAX_FRAMES;
        if (len < LOOPER_STUTTER_MIN_FRAMES) len = LOOPER_STUTTER_MIN_FRAMES;
        g_stut_len = len;
        g_stut_start = (g_stut_wr + LOOPER_STUTTER_MAX_FRAMES - len) % LOOPER_STUTTER_MAX_FRAMES;
        g_stut_pos = 0u;
        g_stut_on = 1u;
    } else if (!active && g_stut_on) {
        g_stut_on = 0u;
    }
    irq_restore(pm);
}

void looper_stutter_process_block(float *l, float *r, int n) {
    if (!g_stut_buf || !l || !r || n <= 0) return;
    const float fade_step = 1.0f / 192.0f; /* ~4 ms smooth fade in/out */
    const uint32_t cap = LOOPER_STUTTER_MAX_FRAMES;
    const uint32_t xfade = 192u;
    float f = g_stut_fade;
    int on = g_stut_on;
    uint32_t wr = g_stut_wr;
    uint32_t len = g_stut_len;
    if (len < LOOPER_STUTTER_MIN_FRAMES || len > cap) len = 12000u;
    uint32_t pos = g_stut_pos;
    uint32_t start = g_stut_start;

    for (int i = 0; i < n; i++) {
        float xl = l[i], xr = r[i];
        if (!on && f == 0.0f) {
            float cl = (xl > 1.0f) ? 1.0f : ((xl < -1.0f) ? -1.0f : xl);
            float cr = (xr > 1.0f) ? 1.0f : ((xr < -1.0f) ? -1.0f : xr);
            g_stut_buf[wr * 2u]      = (int16_t)(cl * 32767.0f);
            g_stut_buf[wr * 2u + 1u] = (int16_t)(cr * 32767.0f);
            wr++;
            if (wr >= cap) wr = 0u;
        }
        if (on) {
            f += fade_step;
            if (f > 1.0f) f = 1.0f;
        } else if (f > 0.0f) {
            f -= fade_step;
            if (f < 0.0f) f = 0.0f;
        }
        if (f > 0.0f) {
            uint32_t idx = start + pos;
            if (idx >= cap) idx -= cap;
            float sl = (float)g_stut_buf[idx * 2u] * (1.0f / 32768.0f);
            float sr = (float)g_stut_buf[idx * 2u + 1u] * (1.0f / 32768.0f);
            /* Gentle wraparound window so slice repeat is clickless. */
            if (pos < xfade) {
                float w = (float)pos * (1.0f / (float)xfade);
                sl *= w; sr *= w;
            } else if (pos + xfade >= len) {
                float w = (float)(len - pos) * (1.0f / (float)xfade);
                sl *= w; sr *= w;
            }
            l[i] = xl * (1.0f - f) + sl * f;
            r[i] = xr * (1.0f - f) + sr * f;
            pos++;
            if (pos >= len) pos = 0u;
        }
    }
    g_stut_wr = wr;
    g_stut_pos = pos;
    g_stut_fade = f;
}

LOOPER_COLD_OS void looper_draw_leds(uint32_t tick) {
    static const int led[LOOP_N] = { LED_BASS, LED_MID, LED_TREB };
    int pulse = ((tick / 25u) & 1u) != 0u;
    for (int i = 0; i < LOOP_N; i++) {
        int color = 7;
        uint8_t st = g_loop[i].state;
        int sel = (g_sel == SEL_ALL) || i == (int)g_sel;
        if (g_clear_arm && sel) color = ((tick / 8u) & 1u) ? 2 : 7;
        else if (st == LOOP_REC) color = 2;
        else if (st == LOOP_PLAY) { /* green, purple reversed, cyan half speed, blue both */
            static const uint8_t play_col[4] = { 0u, 5u, 4u, 1u };
            const loop_t *L = &g_loop[i]; /* flash at its top: on the cycle's top when synced */
            uint32_t from_top = L->rev ? (L->top + L->length - 1u - L->pos) % L->length
                                       : (L->pos + L->length - L->top) % L->length;
            int top = from_top < 480u;
            color = top ? 6 : play_col[(g_loop[i].rev ? 1 : 0) | (g_loop[i].half ? 2 : 0)];
        }
        else if (st == LOOP_MUTE) color = 3;
        if (sel && pulse && color != 2 && !g_clear_arm) color = 6;
        board_led_color_idx(led[i], color);
    }
}
