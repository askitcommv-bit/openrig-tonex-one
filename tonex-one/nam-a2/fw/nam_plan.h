#ifndef NAM_PLAN_H
#define NAM_PLAN_H
/* Which NAM engine serves which NAM block after a preset switch, and when each one warms up
 * (dsp.c). Apart and free of state so the host tests can walk every case (fw/tests/test_nam_plan.c).
 *
 * Two engines serve the two NAM blocks (unit 0 = NAM 1, unit 1 = NAM 2). An engine must be warm, brought
 * to where silence leaves it (nam_rest.h) after a load or after sitting unused, before it is heard:
 * a cold engine rings through the cab for ~100 ms. Up to v1.3.49 a preset with captures in both
 * NAM blocks reloaded both engines cold at 0.0 and held the output for only 8 ms, even when one of
 * the blocks was off: a muffled thump on every switch into it (GitHub #25, -24 dBFS measured on
 * the pedal with the guitar silent; gone with the engine warmed first).
 *
 * The plan:
 * - NAM_PLAN_FADE: the NAMs the new preset plays are already playing on an engine (same capture),
 *   or the new preset plays no NAM. Fade out, put the preset in place, fade in.
 * - NAM_PLAN_PREWARM: the one NAM the new preset plays that isn't playing yet warms in an engine the
 *   old preset isn't playing, while the old preset plays on, then the fade. Gapless.
 * - NAM_PLAN_RELOAD: two new NAMs, no engine free for the one, or a switch while the last one is being
 *   put in place: the engines reload at 0.0 (as before).
 * A NAM the new preset holds but has off ("late") warms after the fade-in, where nobody hears it. */

#include <stdint.h>

enum { NAM_PLAN_FADE = 0, NAM_PLAN_PREWARM = 1, NAM_PLAN_RELOAD = 2 };
#define NAM_PLAN_NO_ENG 0xFFu

typedef struct {
    uint8_t want[2];       /* unit u has a capture in the new preset */
    uint8_t audible[2];    /* ... and plays it: block on, NAM model (not the amp sim) */
    uint8_t holds[2][2];   /* holds[e][u]: engine e holds unit u's new capture */
    uint8_t heard[2];      /* engine e is playing in the chain heard now */
    uint8_t cur_eng_of[2]; /* engine serving unit u now */
    uint8_t committing;    /* the last switch is still being put in place at 0.0 */
} nam_plan_in_t;

typedef struct {
    uint8_t path;          /* NAM_PLAN_* */
    uint8_t eng_of[2];     /* engine serving unit u after the switch (FADE and PREWARM) */
    uint8_t warm_eng;      /* PREWARM: the engine to warm before the fade-out */
    uint8_t warm_load;     /* ... which must load the capture first */
    uint8_t late[2];       /* FADE and PREWARM: unit u's engine warms after the fade-in */
    uint8_t late_load[2];  /* ... which must load the capture first */
} nam_plan_t;

static inline nam_plan_t nam_plan(const nam_plan_in_t *in) {
    nam_plan_t p;
    p.path = NAM_PLAN_FADE;
    p.eng_of[0] = in->cur_eng_of[0];
    p.eng_of[1] = in->cur_eng_of[1];
    p.warm_eng = NAM_PLAN_NO_ENG;
    p.warm_load = 0u;
    p.late[0] = p.late[1] = 0u;
    p.late_load[0] = p.late_load[1] = 0u;

    if (in->committing) {
        p.path = NAM_PLAN_RELOAD;
        return p;
    }
    if (in->audible[0] && in->audible[1]) {
        /* At least one has to play on, the other as well or on the free engine */
        for (int e = 0; e < 2; e++) {
            const int o = e ^ 1;
            for (int k = 0; k < 2; k++) {
                const int u = k ^ (in->cur_eng_of[1] == e), v = u ^ 1; /* the unit it serves now first */
                const int plays = in->heard[o] && in->holds[o][v];
                if (!in->heard[e] || !in->holds[e][u] || (in->heard[o] && !plays)) continue;
                p.eng_of[u] = (uint8_t)e;
                p.eng_of[v] = (uint8_t)o;
                if (!plays) {
                    p.path = NAM_PLAN_PREWARM;
                    p.warm_eng = (uint8_t)o;
                    p.warm_load = (uint8_t)!in->holds[o][v];
                }
                return p;
            }
        }
        p.path = NAM_PLAN_RELOAD;
        return p;
    }
    int u = in->audible[0] ? 0 : in->audible[1] ? 1 : -1;
    if (u >= 0) {
        int v = u ^ 1, e = -1;
        for (int k = 0; k < 2; k++) {
            if (in->heard[k] && in->holds[k][u]) e = k; /* plays on as it is: no warm-up */
        }
        if (e < 0) {
            /* A free engine (not heard now): one that holds the capture saves the load, one that
             * doesn't hold the other unit's capture saves the late load. */
            int score = -1;
            for (int k = 0; k < 2; k++) {
                if (in->heard[k]) continue;
                int s = 2 * in->holds[k][u] + !(in->want[v] && in->holds[k][v]);
                if (s > score) { score = s; e = k; }
            }
            if (e < 0) {
                p.path = NAM_PLAN_RELOAD;
                return p;
            }
            p.path = NAM_PLAN_PREWARM;
            p.warm_eng = (uint8_t)e;
            p.warm_load = (uint8_t)!in->holds[e][u];
        }
        p.eng_of[u] = (uint8_t)e;
        p.eng_of[v] = (uint8_t)(e ^ 1);
    }
    for (int k = 0; k < 2; k++) {
        if (k == u || !in->want[k]) continue;
        p.late[k] = 1u;
        p.late_load[k] = (uint8_t)!in->holds[p.eng_of[k]][k];
    }
    return p;
}

#endif
