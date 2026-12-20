/* Host tests for spectrum.c: a sine lands in its band at its level, the output ring is analysed
 * apart from the input, low notes are not lost between bins, silence reads the floor. */
#include <math.h>
#include <stdio.h>
#include <stdlib.h>

#include "../spectrum.c"

static int g_fail;
#define CHECK(cond, ...)                                   \
    do {                                                   \
        if (!(cond)) {                                     \
            printf("FAIL %s:%d ", __FILE__, __LINE__);     \
            printf(__VA_ARGS__);                           \
            printf("\n");                                  \
            g_fail = 1;                                    \
        }                                                  \
    } while (0)

static int band_of(float hz) { return (int)floorf(64.0f * log10f(hz / 20.0f) / 3.0f); }

/* Feeds in = sine(hz, amp), out = in * out_gain for `samples` samples, 48 at a time. */
static void feed(float hz, float amp, float out_gain, int samples) {
    static double ph;
    float l[48], r[48], ol[48], orr[48];
    for (int done = 0; done < samples; done += 48) {
        for (int i = 0; i < 48; i++) {
            float x = amp * (float)sin(ph);
            ph += 6.283185307179586 * hz / 48000.0;
            l[i] = r[i] = x;
            ol[i] = orr[i] = x * out_gain;
        }
        spectrum_capture(0, l, r, 48);
        spectrum_capture(1, ol, orr, 48);
    }
}

/* Power sum of bands lo..hi, in dB. */
static float sum_db(const uint8_t *b, int lo, int hi) {
    double p = 0.0;
    for (int k = lo; k <= hi; k++) p += pow(10.0, spectrum_byte_to_db(b[k]) / 10.0);
    return (float)(10.0 * log10(p));
}

int main(void) {
    uint8_t in[SPEC_BANDS], out[SPEC_BANDS];

    spectrum_reset();
    feed(1000.0f, 1.0f, 0.5f, 1920);
    CHECK(spectrum_analyse(in, out) == 0, "under 2048 samples: nothing yet");

    feed(1000.0f, 1.0f, 0.5f, 2400);
    CHECK(spectrum_analyse(in, out) == 1, "2048 samples: a spectrum");
    int k = band_of(1000.0f);
    float in_db = sum_db(in, k - 1, k + 1), out_db = sum_db(out, k - 1, k + 1);
    CHECK(fabsf(in_db) < 0.8f, "a full-scale 1 kHz sine reads 0 dBFS around its band, got %.2f", in_db);
    CHECK(fabsf(out_db + 6.02f) < 0.8f, "the output at half level reads -6 dB, got %.2f", out_db);
    CHECK(spectrum_byte_to_db(in[k]) > spectrum_byte_to_db(in[k - 6]) + 30.0f, "1 kHz stands 30 dB over the band an octave below");
    CHECK(spectrum_byte_to_db(in[k]) > spectrum_byte_to_db(in[k + 6]) + 30.0f, "and over the band an octave above");

    /* Low E (82 Hz) at -20 dBFS: under 4 bins of resolution, its energy still adds up. */
    spectrum_reset();
    feed(82.4f, 0.1f, 1.0f, 4800);
    CHECK(spectrum_analyse(in, out) == 1, "low E analysed");
    int e = band_of(82.4f);
    float e_db = sum_db(in, e - 6, e + 6);
    CHECK(fabsf(e_db + 20.0f) < 1.0f, "low E at -20 dBFS reads -20 dB over its third of an octave, got %.2f", e_db);
    int peak = 0;
    for (int i = 1; i < (int)SPEC_BANDS; i++) if (in[i] > in[peak]) peak = i;
    CHECK(abs(peak - e) <= 2, "its loudest band is its own (band %d, got %d)", e, peak);

    /* 8 kHz: the top of the range resolves too. */
    spectrum_reset();
    feed(8000.0f, 0.5f, 1.0f, 2400);
    spectrum_analyse(in, out);
    int h = band_of(8000.0f);
    float h_db = sum_db(in, h - 1, h + 1);
    CHECK(fabsf(h_db + 6.02f) < 0.8f, "8 kHz at half scale reads -6 dB, got %.2f", h_db);

    /* Silence reads the floor everywhere. */
    spectrum_reset();
    feed(1000.0f, 0.0f, 1.0f, 2400);
    spectrum_analyse(in, out);
    int floor_all = 1;
    for (int i = 0; i < (int)SPEC_BANDS; i++) floor_all &= (in[i] == 0u && out[i] == 0u);
    CHECK(floor_all, "silence: every band at the floor");

    CHECK(spectrum_db_to_byte(0.0f) == 127u && spectrum_db_to_byte(-96.0f) == 0u && spectrum_db_to_byte(5.0f) == 127u,
          "byte scale: 0 dBFS = 127, -96 dBFS = 0, clipped above");

    /* Incremental spectrum_step() matches spectrum_analyse() byte-for-byte in 32 slices. */
    spectrum_reset();
    feed(1000.0f, 0.8f, 0.25f, 2400);
    uint8_t ref_in[SPEC_BANDS], ref_out[SPEC_BANDS];
    CHECK(spectrum_analyse(ref_in, ref_out) == 1, "reference analyse succeeded");
    CHECK(spectrum_busy() == 0, "idle after analyse");
    CHECK(spectrum_begin() == 1, "incremental begin succeeded");
    CHECK(spectrum_busy() == 1, "busy while stepping");
    CHECK(spectrum_begin() == 0, "second begin rejected while busy");
    int slices = 0;
    while (!spectrum_step(in, out) && slices < 100) slices++;
    slices++;
    CHECK(slices == 32, "expected 32 incremental slices (tables warm), got %d", slices);
    CHECK(spectrum_busy() == 0, "idle once final slice returns 1");
    int exact = 1;
    for (int i = 0; i < (int)SPEC_BANDS; i++) exact &= (in[i] == ref_in[i] && out[i] == ref_out[i]);
    CHECK(exact, "incremental step output is byte-identical to spectrum_analyse");

    /* Live capture interleaved between slices stays tear-free. */
    spectrum_reset();
    feed(1000.0f, 1.0f, 0.5f, 2400);
    CHECK(spectrum_begin() == 1, "interleaved begin succeeded");
    slices = 0;
    while (!spectrum_step(in, out) && slices < 100) {
        feed(1000.0f, 1.0f, 0.5f, 48);
        slices++;
    }
    in_db = sum_db(in, k - 1, k + 1);
    out_db = sum_db(out, k - 1, k + 1);
    CHECK(fabsf(in_db) < 0.8f, "interleaved capture 1 kHz in stays 0 dBFS, got %.2f", in_db);
    CHECK(fabsf(out_db + 6.02f) < 0.8f, "interleaved capture 1 kHz out stays -6 dB, got %.2f", out_db);
    CHECK(spectrum_byte_to_db(in[k]) > spectrum_byte_to_db(in[k - 6]) + 30.0f,
          "interleaved capture keeps >30 dB sideband rejection");

    /* spectrum_reset() cancels an in-flight pass cleanly. */
    CHECK(spectrum_begin() == 1, "begin before cancel");
    CHECK(spectrum_step(in, out) == 0, "partial step before cancel");
    spectrum_reset();
    CHECK(spectrum_busy() == 0, "reset cancels in-flight pass");
    CHECK(spectrum_step(in, out) == 0, "step after reset is a no-op");

    if (g_fail) { printf("test_spectrum: FAILED\n"); return 1; }
    printf("test_spectrum: all passed\n");
    return 0;
}
