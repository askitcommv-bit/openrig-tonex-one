/* Host unit test for the IR Reverb convolution engine (conv_rev.c): the decimated (CR_D) partitioned,
 * time-spread engine must match a direct 48 kHz convolution of band-limited input (inside the
 * resampling filters' flat band), 94/95 samples late, across all five partition levels, with
 * and without pre-delay, for mono and stereo IRs. Runs at the build's DSP_BLOCK_SIZE (12, 24 or 48), or
 * with -DDSP_RUNTIME_AUDIO_MODE at 12 and then 48 frames, restarting the engine in between. */
#include <math.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#include "../conv_rev.h"

static uint8_t g_fake_sdram[16u * 1024u * 1024u];
static size_t  g_sdram_off = 0u;
int    sdram_ok(void) { return 1; }
size_t sdram_bytes_free(void) { return sizeof(g_fake_sdram) - g_sdram_off; }
void  *sdram_alloc(size_t n) {
    n = (n + 31u) & ~(size_t)31u;
    if (g_sdram_off + n > sizeof(g_fake_sdram)) return NULL;
    void *p = &g_fake_sdram[g_sdram_off];
    g_sdram_off += n;
    return p;
}

void  *ocram_alloc(size_t n) { return sdram_alloc(n); }
#ifdef DSP_RUNTIME_AUDIO_MODE
uint32_t g_dsp_block_size = 12u;
#endif

#include "../conv_rev.c"

static int g_fail = 0;
#define CHECK(c, ...) do { if (!(c)) { printf("FAIL %s:%d: ", __FILE__, __LINE__); printf(__VA_ARGS__); printf("\n"); g_fail = 1; } } while (0)

static uint32_t g_rng = 12345u;
static float rnd(void) {
    g_rng = g_rng * 1664525u + 1013904223u;
    return (float)((int32_t)(g_rng >> 8) - (1 << 23)) / (float)(1 << 23);
}

static void upload(const float *ir_l, const float *ir_r, uint32_t len, uint8_t ch) {
    CHECK(conv_rev_upload_begin(len, ch), "begin");
    for (uint32_t off = 0u; off < len; off += 75u) {
        uint32_t n = (len - off < 75u) ? len - off : 75u;
        CHECK(conv_rev_upload_put(0, off, ir_l + off, n), "put L");
        if (ch == 2u) CHECK(conv_rev_upload_put(1, off, ir_r + off, n), "put R");
    }
    CHECK(conv_rev_upload_commit(), "commit");
    int steps = 0;
    while (conv_rev_build_step()) steps++;
    conv_rev_status_t st;
    conv_rev_get_status(&st);
    CHECK(st.state == CONV_REV_READY, "state %u after %d steps", st.state, steps);
}

/* Runs x through the engine (wet only) and returns the max error against direct convolution. */
static double run_case(const float *ir_l, const float *ir_r, uint32_t len, uint8_t pd_cc, uint32_t nblk) {
    fx_block_t b;
    memset(&b, 0, sizeof(b));
    b.p[0] = pd_cc; b.p[1] = 127u; b.p[2] = 64u; b.p[3] = 127u;
    const uint32_t B = DSP_BLOCK_SIZE, n = nblk * B;
    float *x = calloc(n, sizeof(float)), *yl = calloc(n, sizeof(float)), *yr = calloc(n, sizeof(float));
    /* Noise inside the resampling filters' flat band: low-passed at 8 kHz (24 kHz engine) or 4 kHz
     * (16 kHz engine) with a 255-tap Blackman-windowed sinc, ~-75 dB 1.5 kHz above that. */
    enum { LPT = 255 };
    float lp[LPT], sum = 0.0f;
    for (int j = 0; j < LPT; j++) {
        double t = j - (LPT - 1) / 2.0, fc = (CR_D == 1u ? 20000.0 : CR_D == 2u ? 8000.0 : 4000.0) / 48000.0;
        double sn = (t == 0.0) ? 2.0 * fc : sin(2.0 * M_PI * fc * t) / (M_PI * t);
        double win = 0.42 - 0.5 * cos(2.0 * M_PI * j / (LPT - 1)) + 0.08 * cos(4.0 * M_PI * j / (LPT - 1));
        lp[j] = (float)(sn * win);
        sum += lp[j];
    }
    float *nz = calloc(n, sizeof(float));
    for (uint32_t i = 0u; i < n / 2u; i++) nz[i] = rnd();
    for (uint32_t i = 0u; i < n; i++) {
        double acc = 0.0;
        for (int j = 0; j < LPT && (uint32_t)j <= i; j++) acc += (double)lp[j] * nz[i - (uint32_t)j];
        x[i] = (float)(acc / sum);
    }
    free(nz);
    float l[DSP_MAX_BLOCK_SIZE], r[DSP_MAX_BLOCK_SIZE];
    const size_t bytes = B * sizeof(float);
    /* A skipped block makes the engine resync (clear its rings), passing silence (mix 100 %). */
    conv_rev_begin_block();
    for (int k = 0; k < 40; k++) {
        conv_rev_begin_block();
        memset(l, 0, bytes); memset(r, 0, bytes);
        conv_rev_process(0, l, r, &b);
    }
    for (uint32_t k = 0u; k < nblk; k++) {
        conv_rev_begin_block();
        memcpy(l, &x[k * B], bytes);
        memcpy(r, &x[k * B], bytes);
        conv_rev_process(0, l, r, &b);
        /* The main loop's idle time between blocks: none, one or a few background slices. */
        for (uint32_t n = k % 3u; n > 0u; n--) (void)conv_rev_bg_step();
        memcpy(&yl[k * B], l, bytes);
        memcpy(&yr[k * B], r, bytes);
    }
    uint32_t pd = ((uint32_t)pd_cc * CR_PD_MAX) / 127u;
    pd = CR_D * (pd > CR_WET_DELAY ? pd : CR_WET_DELAY); /* 48 kHz samples: the wet delay is the minimum */
    const uint32_t lat = CR_LAT;                                    /* filters + the IR's delay */
    double g = db_to_lin_approx(0.0f), err = 0.0, peak = 0.0;
    for (uint32_t i = 0u; i < n; i++) {
        double el = 0.0, er = 0.0;
        for (uint32_t j = 0u; j < len && j + pd + lat <= i; j++) {
            el += (double)x[i - lat - pd - j] * ir_l[j];
            er += (double)x[i - lat - pd - j] * ir_r[j];
        }
        el *= g; er *= g;
        if (fabs(el) > peak) peak = fabs(el);
        double d = fmax(fabs(el - yl[i]), fabs(er - yr[i]));
        if (d > err) err = d;
    }
    free(x); free(yl); free(yr);
    return err / (peak > 0.0 ? peak : 1.0);
}

/* Stereo IR over every level, with and without pre-delay, then a short mono IR. */
static void run_block_size(float *hl, float *hr, uint32_t len) {
    const uint32_t B = DSP_BLOCK_SIZE, wet = CR_D * CR_WET_DELAY / B + 1u; /* blocks before the wet path starts */
    upload(hl, hr, len, 2u);
    uint32_t nblk = (len + len / 2u) / B + 4u;
    /* Resampling filters flat to +-0.02 dB in that band, fp16 spectra (11-bit mantissa): ~1e-3 .. 3e-3. */
    double e = run_case(hl, hr, len, 0u, nblk);
    printf("conv_rev B=%u stereo %u taps: rel err %.2e\n", B, len, e);
    CHECK(e < 5e-3, "stereo IR error %.3e", e);

    e = run_case(hl, hr, len, 127u, nblk + CR_D * CR_PD_MAX / B + 1u);
    printf("conv_rev B=%u stereo + 250 ms pre-delay: rel err %.2e\n", B, e);
    CHECK(e < 5e-3, "pre-delay error %.3e", e);

    /* Short mono IR: only the first level runs, and both sides play it. */
    upload(hl, NULL, 100u, 1u);
    e = run_case(hl, hl, 100u, 0u, 80u + wet);
    printf("conv_rev B=%u mono 100 taps: rel err %.2e\n", B, e);
    CHECK(e < 5e-3, "mono IR error %.3e", e);
}

int main(void) {
    CHECK(conv_rev_init(), "init");
    const uint32_t len = 5u * CR_D * CR_PMAX + 17u; /* every level, last partition partial */
    CHECK(len <= CONV_REV_MAX_SAMPLES, "test IR too long");
    float *hl = malloc(len * sizeof(float)), *hr = malloc(len * sizeof(float));
    for (uint32_t i = 0u; i < len; i++) {
        float env = expf(-(float)i / (float)(len / 4u));
        hl[i] = rnd() * env * 0.05f;
        hr[i] = rnd() * env * 0.05f;
    }
    hl[0] = 0.5f;
    run_block_size(hl, hr, len);
#ifdef DSP_RUNTIME_AUDIO_MODE
    g_dsp_block_size = 48u; /* High Headroom: the same partitions, four times the block */
    conv_rev_restart();
    run_block_size(hl, hr, len);
#endif

    /* An upload that never got all its samples is refused. */
    CHECK(conv_rev_upload_begin(1000u, 1u), "begin short");
    CHECK(!conv_rev_upload_commit(), "commit without samples must fail");
    CHECK(!conv_rev_upload_begin(CONV_REV_MAX_SAMPLES + 1u, 1u), "too long must fail");

    free(hl); free(hr);
    if (!g_fail) printf("test_conv_rev: PASS\n");
    return g_fail;
}
