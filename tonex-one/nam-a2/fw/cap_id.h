/* Which capture is it: a 64-bit fingerprint of a capture's weights.
 *
 * Presets often keep the same capture in different pool slots, and a switch must know whether a NAM
 * engine already holds what the new preset wants. The weights are 1871 words of SDRAM: reading them
 * takes ~85 us, and a switch used to do it up to five times (hash both, compare the copies), 0.4 ms
 * between two audio blocks. Now each pool slot has its fingerprint worked out once, a few words at a
 * time while nothing else runs (cap_id_learn), and a switch only looks it up (cap_id_get).
 *
 * The lookup trusts nobody to report that a slot was rewritten: it compares a sample of the weights
 * (cap_id_stamp: ~130 words spread over the capture, the last ones included), and works the
 * fingerprint out again if that moved. Two captures share no weights to speak of, so a slot that got
 * another capture always shows.
 *
 * Pure: host tests in tests/test_cap_id.c. */
#ifndef CAP_ID_H
#define CAP_ID_H

#include <stdint.h>

typedef uint64_t cap_id_t;
#define CAP_ID_NONE 0ull /* no capture; never the fingerprint of one */

/* One pool slot. All zero: not known yet. */
typedef struct {
    cap_id_t id;
    uint32_t stamp;
    uint32_t rsv;
} cap_id_entry_t;

/* A fingerprint being worked out. */
typedef struct {
    uint32_t a, b;  /* two hashes that mix in different ways */
    uint32_t off;   /* words done */
    uint32_t stamp; /* of the weights when it started */
} cap_id_job_t;

static inline uint32_t cap_id_rotl(uint32_t x, int k) { return (x << k) | (x >> (32 - k)); }

static inline uint32_t cap_id_stamp(const uint32_t *w, uint32_t n) {
    uint32_t h = n;
    for (uint32_t i = 0; i < n; i += 128u) { /* 8 words out of 128: one or two cache lines each */
        for (uint32_t k = i; k < i + 8u && k < n; k++) h = (cap_id_rotl(h, 5) ^ w[k]) * 0x9E3779B1u;
    }
    for (uint32_t k = (n > 8u) ? n - 8u : 0u; k < n; k++) h = (cap_id_rotl(h, 5) ^ w[k]) * 0x9E3779B1u;
    return h;
}

static inline void cap_id_begin(cap_id_job_t *j, const uint32_t *w, uint32_t n) {
    j->a = 0x243F6A88u;
    j->b = 0x85A308D3u;
    j->off = 0u;
    j->stamp = cap_id_stamp(w, n);
}

static inline void cap_id_run(cap_id_job_t *j, const uint32_t *w, uint32_t n, uint32_t max_words) {
    uint32_t a = j->a, b = j->b, i = j->off;
    const uint32_t end = (n - i > max_words) ? i + max_words : n;
    for (; i < end; i++) {
        const uint32_t v = w[i];
        a = (cap_id_rotl(a, 5) ^ v) * 0x9E3779B1u;
        b = cap_id_rotl(b ^ (cap_id_rotl(v * 0xCC9E2D51u, 15) * 0x1B873593u), 13) * 5u + 0xE6546B64u;
    }
    j->a = a; j->b = b; j->off = i;
}

static inline cap_id_t cap_id_done(const cap_id_job_t *j, cap_id_entry_t *e) {
    const cap_id_t id = ((cap_id_t)j->a << 32) | j->b;
    e->stamp = j->stamp;
    e->id = (id == CAP_ID_NONE) ? 1u : id;
    return e->id;
}

/* The fingerprint of the capture at `w`, from its entry when that still holds. */
static inline cap_id_t cap_id_get(cap_id_entry_t *e, const uint32_t *w, uint32_t n) {
    cap_id_job_t j;
    if (e->id != CAP_ID_NONE && e->stamp == cap_id_stamp(w, n)) return e->id;
    cap_id_begin(&j, w, n);
    cap_id_run(&j, w, n, n);
    return cap_id_done(&j, e);
}

/* The same ahead of time, max_words per call. Start with j->off == 0; returns 1 when the entry is set. */
static inline int cap_id_learn(cap_id_job_t *j, cap_id_entry_t *e, const uint32_t *w, uint32_t n,
                               uint32_t max_words) {
    if (j->off == 0u) cap_id_begin(j, w, n);
    cap_id_run(j, w, n, max_words);
    if (j->off < n) return 0;
    if (j->stamp == cap_id_stamp(w, n)) (void)cap_id_done(j, e); /* else rewritten meanwhile: next time */
    j->off = 0u;
    return 1;
}

#endif
