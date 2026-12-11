/* Parity reference generator. Usage: gen <out-dir>
 * Reads <out-dir>/cases.txt and <out-dir>/stim/<id>.f32 (interleaved stereo f32, written by the
 * Rust `manifest` binary), runs each case through the firmware C and writes
 * <out-dir>/ref/<case>.f32 (interleaved stereo f32). */
#define _GNU_SOURCE
#include "harness.h"
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <xmmintrin.h>
#include <pmmintrin.h>

/* Family runners, one fam_<family>.c each. Weak: a family without a runner yet is skipped. */
#define RUNNER(n) int run_##n(const case_t *, const float *, const float *, float *, float *, int) __attribute__((weak));
RUNNER(gate) RUNNER(comp) RUNNER(drive) RUNNER(eq) RUNNER(filter) RUNNER(mod) RUNNER(mod2)
RUNNER(pitch) RUNNER(delay) RUNNER(reverb) RUNNER(acoustic) RUNNER(freeze) RUNNER(amp)
RUNNER(cab) RUNNER(nam) RUNNER(looper) RUNNER(engine) RUNNER(tuner)

static runner_fn find_runner(const char *fam) {
#define TRY(n) if (!strcmp(fam, #n)) return run_##n;
    TRY(gate) TRY(comp) TRY(drive) TRY(eq) TRY(filter) TRY(mod) TRY(mod2) TRY(pitch) TRY(delay)
    TRY(reverb) TRY(acoustic) TRY(freeze) TRY(amp) TRY(cab) TRY(nam) TRY(looper) TRY(engine)
    TRY(tuner)
    return NULL;
}

int extra_int(const case_t *c, const char *key, int def) {
    size_t kl = strlen(key);
    const char *s = c->extra;
    while (*s) {
        while (*s == ' ') s++;
        if (!strncmp(s, key, kl) && s[kl] == '=') return atoi(s + kl + 1);
        while (*s && *s != ' ') s++;
    }
    return def;
}

void case_knobs_at(const case_t *c, int blk, int *sub, uint8_t p[4]) {
    int chg = extra_int(c, "chg", -1);
    int after = (chg >= 0 && blk >= chg);
    *sub = after ? extra_int(c, "qsub", c->sub) : c->sub;
    static const char *qk[4] = { "q0", "q1", "q2", "q3" };
    for (int k = 0; k < 4; k++) p[k] = (uint8_t)(after ? extra_int(c, qk[k], c->p[k]) : c->p[k]);
}

static float *load_f32(const char *path, long *count) {
    FILE *f = fopen(path, "rb");
    if (!f) return NULL;
    fseek(f, 0, SEEK_END);
    long n = ftell(f) / 4;
    fseek(f, 0, SEEK_SET);
    float *b = malloc(n * 4);
    if (fread(b, 4, n, f) != (size_t)n) { fclose(f); free(b); return NULL; }
    fclose(f);
    *count = n;
    return b;
}

/* The pedal keeps its FX buffer pool at a fixed OCRAM address (fx.c FXRAM). */
static void map_fixed_ram(void) {
    void *p = mmap((void *)0x20200000u, 0x20000u, PROT_READ | PROT_WRITE,
                   MAP_PRIVATE | MAP_ANONYMOUS | MAP_FIXED_NOREPLACE, -1, 0);
    if (p != (void *)0x20200000u) { perror("mmap FXRAM"); exit(2); }
}

int main(int argc, char **argv) {
    if (argc < 2) { fprintf(stderr, "usage: gen <out-dir>\n"); return 2; }
    _MM_SET_FLUSH_ZERO_MODE(_MM_FLUSH_ZERO_ON);           /* the pedal runs with FTZ */
    _MM_SET_DENORMALS_ZERO_MODE(_MM_DENORMALS_ZERO_ON);
    map_fixed_ram();
    char path[1024];
    snprintf(path, sizeof path, "%s/cases.txt", argv[1]);
    FILE *cf = fopen(path, "r");
    if (!cf) { perror(path); return 2; }
    char line[1024];
    int ran = 0, skipped = 0;
    while (fgets(line, sizeof line, cf)) {
        if (line[0] == '#' || line[0] == '\n') continue;
        case_t c; memset(&c, 0, sizeof c);
        int off = 0;
        if (sscanf(line, "%95s %23s %d %d %d %d %d %31s %n", c.name, c.fam, &c.sub, &c.p[0], &c.p[1],
                   &c.p[2], &c.p[3], c.stim, &off) < 8) continue;
        strncpy(c.extra, line + off, sizeof c.extra - 1);
        c.extra[strcspn(c.extra, "\r\n")] = 0;
        runner_fn fn = find_runner(c.fam);
        if (!fn) { skipped++; continue; }
        snprintf(path, sizeof path, "%s/stim/%s.f32", argv[1], c.stim);
        long n = 0;
        float *st = load_f32(path, &n);
        if (!st) { perror(path); return 2; }
        int frames = (int)(n / 2), nblocks = frames / PB;
        frames = nblocks * PB;
        float *il = malloc(frames * 4), *ir = malloc(frames * 4);
        float *ol = calloc(frames, 4), *orr = calloc(frames, 4);
        for (int i = 0; i < frames; i++) { il[i] = st[2 * i]; ir[i] = st[2 * i + 1]; }
        if (fn(&c, il, ir, ol, orr, nblocks) != 0) { fprintf(stderr, "case %s failed\n", c.name); return 1; }
        snprintf(path, sizeof path, "%s/ref/%s.f32", argv[1], c.name);
        FILE *of = fopen(path, "wb");
        if (!of) { perror(path); return 2; }
        for (int i = 0; i < frames; i++) { fwrite(&ol[i], 4, 1, of); fwrite(&orr[i], 4, 1, of); }
        fclose(of);
        free(st); free(il); free(ir); free(ol); free(orr);
        ran++;
    }
    fclose(cf);
    printf("parity gen: %d cases, %d skipped (no runner)\n", ran, skipped);
    return 0;
}
