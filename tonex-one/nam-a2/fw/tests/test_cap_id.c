/* Host test for cap_id.h: gcc -Wall -Wextra -o t test_cap_id.c && ./t */
#include <stdio.h>
#include <string.h>
#include "../cap_id.h"

#define N 1871u /* the weights of an A2-Lite capture */

static int fails;
#define CHECK(c) do { if (!(c)) { printf("FAIL line %d: %s\n", __LINE__, #c); fails++; } } while (0)

static uint32_t g_rnd = 1u;
static void capture(uint32_t *w) {
    for (uint32_t i = 0; i < N; i++) {
        g_rnd = g_rnd * 1664525u + 1013904223u;
        float f = (float)(int32_t)g_rnd * (1.0f / 2147483648.0f);
        memcpy(&w[i], &f, 4);
    }
}

static cap_id_t fresh(const uint32_t *w) {
    cap_id_entry_t e = { 0 };
    return cap_id_get(&e, w, N);
}

int main(void) {
    static uint32_t a[N], b[N];
    capture(a);
    memcpy(b, a, sizeof(b));
    CHECK(fresh(a) != CAP_ID_NONE);
    CHECK(fresh(a) == fresh(b)); /* a copy in another slot is the same capture */

    /* One bit anywhere makes it another capture */
    for (uint32_t i = 0; i < N; i++) {
        b[i] ^= 1u << (i % 32u);
        CHECK(fresh(b) != fresh(a));
        b[i] = a[i];
    }
    /* So does turning the polarity of any two weights (a plain FNV hash by word misses that) */
    b[10] ^= 0x80000000u; b[11] ^= 0x80000000u;
    CHECK(fresh(b) != fresh(a));
    CHECK((uint32_t)fresh(b) != (uint32_t)fresh(a) && fresh(b) >> 32 != fresh(a) >> 32);

    /* A slot that got another capture shows, whoever wrote it */
    cap_id_entry_t e = { 0 };
    const cap_id_t ia = cap_id_get(&e, a, N);
    CHECK(cap_id_get(&e, a, N) == ia && e.id == ia);
    capture(b);
    CHECK(cap_id_get(&e, b, N) == fresh(b) && e.id != ia);
    /* also when only its last weight (the output level) differs, or half of it was written */
    memcpy(b, a, sizeof(b));
    CHECK(cap_id_get(&e, b, N) == ia);
    b[N - 1u] ^= 1u;
    CHECK(cap_id_get(&e, b, N) == fresh(b) && e.id != ia);

    /* Learned a few words at a time, it is the same */
    memset(&e, 0, sizeof(e));
    cap_id_job_t j = { 0 };
    int calls = 1;
    while (!cap_id_learn(&j, &e, a, N, 128u)) { CHECK(e.id == CAP_ID_NONE); calls++; }
    CHECK(calls == 15 && e.id == ia && j.off == 0u);
    /* and a capture rewritten halfway is not learned, but the next round gets it */
    memset(&e, 0, sizeof(e));
    memcpy(b, a, sizeof(b));
    CHECK(cap_id_learn(&j, &e, b, N, 128u) == 0);
    capture(b);
    while (!cap_id_learn(&j, &e, b, N, 128u)) {}
    CHECK(e.id == CAP_ID_NONE);
    while (!cap_id_learn(&j, &e, b, N, 128u)) {}
    CHECK(e.id == fresh(b));

    printf(fails ? "cap_id: %d FAILED\n" : "cap_id: ok\n", fails);
    return fails != 0;
}
