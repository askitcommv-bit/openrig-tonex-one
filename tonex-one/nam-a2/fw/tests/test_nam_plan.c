/* Host unit tests for the NAM engine plan at a preset switch (fw/nam_plan.h), built with the host gcc:
 *   sh fw/tests/run_host_tests.sh
 * A NAM heard before it is warm thumps (GitHub #25). These walk the cases that matter by name, then
 * every combination of inputs against the rules: the NAM the new preset plays is never put on an
 * engine the old preset is still playing unless it is the same capture playing on, and the output
 * is only held at 0.0 for a reload when no engine is free. */
#include <stdio.h>
#include <string.h>

#include "../nam_plan.h"

static int g_failed;
#define CHECK(cond) do { if (!(cond)) { printf("  FAIL %s:%d  %s\n", __FILE__, __LINE__, #cond); g_failed = 1; } } while (0)

static nam_plan_in_t base(void) {
    nam_plan_in_t in;
    memset(&in, 0, sizeof(in));
    in.cur_eng_of[0] = 0u;
    in.cur_eng_of[1] = 1u;
    return in;
}

static void test_issue_25(void) {
    printf("clean (NAM 1 on engine 0) -> dirty solo (NAM 1 on, NAM 2 holds a capture but is off)\n");
    nam_plan_in_t in = base();
    in.heard[0] = 1u;                  /* the clean preset plays engine 0 */
    in.want[0] = in.audible[0] = 1u;   /* Mesa, on */
    in.want[1] = 1u;                   /* Soldano, off */
    in.holds[1][1] = 1u;               /* engine 1 still holds the Soldano from an earlier visit */
    nam_plan_t p = nam_plan(&in);
    CHECK(p.path == NAM_PLAN_PREWARM);          /* gapless, not a reload at 0.0 */
    CHECK(p.warm_eng == 1u && p.warm_load);
    CHECK(p.eng_of[0] == 1u && p.eng_of[1] == 0u);
    CHECK(!p.late[0] && p.late[1] && p.late_load[1]);
}

static void test_same_capture_plays_on(void) {
    printf("the same capture playing on: just the fade, on the engine it plays on\n");
    nam_plan_in_t in = base();
    in.heard[1] = 1u;                  /* old preset: the Mesa in NAM 2, engine 1 */
    in.holds[1][0] = 1u;
    in.want[0] = in.audible[0] = 1u;   /* new preset: the Mesa in NAM 1 */
    nam_plan_t p = nam_plan(&in);
    CHECK(p.path == NAM_PLAN_FADE);
    CHECK(p.eng_of[0] == 1u && p.eng_of[1] == 0u);
    CHECK(!p.late[0] && !p.late[1]);
}

static void test_free_engine_holding_capture(void) {
    printf("no NAM playing now, engine 1 holds the capture: warm it there, no load\n");
    nam_plan_in_t in = base();
    in.want[1] = in.audible[1] = 1u;
    in.holds[1][1] = 1u;
    nam_plan_t p = nam_plan(&in);
    CHECK(p.path == NAM_PLAN_PREWARM && p.warm_eng == 1u && !p.warm_load);
    CHECK(p.eng_of[1] == 1u && p.eng_of[0] == 0u);
}

static void test_reloads(void) {
    printf("reload at 0.0 only when needed: two new NAMs, both engines busy, or committing\n");
    nam_plan_in_t in = base();
    in.want[0] = in.audible[0] = in.want[1] = in.audible[1] = 1u;
    CHECK(nam_plan(&in).path == NAM_PLAN_RELOAD);

    in = base();
    in.heard[0] = in.heard[1] = 1u;
    in.want[0] = in.audible[0] = 1u;
    CHECK(nam_plan(&in).path == NAM_PLAN_RELOAD);
    in.holds[1][0] = 1u;               /* ... unless one of them plays the same capture on */
    CHECK(nam_plan(&in).path == NAM_PLAN_FADE);

    in = base();
    in.committing = 1u;
    CHECK(nam_plan(&in).path == NAM_PLAN_RELOAD);
}

static void test_two_nams(void) {
    printf("two NAMs in the new preset: one plays on, the other warms in the free engine\n");
    nam_plan_in_t in = base();
    in.want[0] = in.audible[0] = in.want[1] = in.audible[1] = 1u;
    in.heard[0] = in.holds[0][0] = 1u;
    nam_plan_t p = nam_plan(&in);
    CHECK(p.path == NAM_PLAN_PREWARM && p.warm_eng == 1u && p.warm_load);
    CHECK(p.eng_of[0] == 0u && p.eng_of[1] == 1u && !p.late[0] && !p.late[1]);
    in.holds[1][1] = 1u;
    p = nam_plan(&in);
    CHECK(p.path == NAM_PLAN_PREWARM && p.warm_eng == 1u && !p.warm_load);
    in.heard[1] = 1u;                  /* both play on */
    CHECK(nam_plan(&in).path == NAM_PLAN_FADE);
    in.holds[1][1] = 0u;               /* both engines busy, one with another capture */
    CHECK(nam_plan(&in).path == NAM_PLAN_RELOAD);
}

static void test_all_off(void) {
    printf("captures in both blocks, both off: fade, both warm afterwards\n");
    nam_plan_in_t in = base();
    in.want[0] = in.want[1] = 1u;
    in.holds[0][0] = 1u;
    nam_plan_t p = nam_plan(&in);
    CHECK(p.path == NAM_PLAN_FADE);
    CHECK(p.late[0] && !p.late_load[0] && p.late[1] && p.late_load[1]);
}

static void test_every_combination(void) {
    printf("every combination keeps the rules\n");
    int n = 0;
    for (unsigned bits = 0; bits < (1u << 12); bits++) {
        nam_plan_in_t in = base();
        in.want[0] = bits & 1u;
        in.want[1] = (bits >> 1) & 1u;
        in.audible[0] = in.want[0] && ((bits >> 2) & 1u);
        in.audible[1] = in.want[1] && ((bits >> 3) & 1u);
        in.holds[0][0] = (bits >> 4) & 1u;
        in.holds[0][1] = (bits >> 5) & 1u;
        in.holds[1][0] = (bits >> 6) & 1u;
        in.holds[1][1] = (bits >> 7) & 1u;
        in.heard[0] = (bits >> 8) & 1u;
        in.heard[1] = (bits >> 9) & 1u;
        if ((bits >> 10) & 1u) { in.cur_eng_of[0] = 1u; in.cur_eng_of[1] = 0u; }
        in.committing = (bits >> 11) & 1u;
        nam_plan_t p = nam_plan(&in);
        n++;
        if (p.path == NAM_PLAN_RELOAD) {
            int u = in.audible[0] ? 0 : in.audible[1] ? 1 : -1;
            int free_or_on = 0;
            for (int k = 0; k < 2; k++) {
                if (u >= 0 && (!in.heard[k] || in.holds[k][u])) free_or_on = 1;
            }
            if (in.audible[0] && in.audible[1]) {
                free_or_on = 0;
                for (int e = 0; e < 2; e++) { /* unit 0 on engine e: both play on, or one does and the other's engine is free */
                    const int on0 = in.heard[e] && in.holds[e][0], on1 = in.heard[e ^ 1] && in.holds[e ^ 1][1];
                    if ((on0 && on1) || (on0 && !in.heard[e ^ 1]) || (on1 && !in.heard[e])) free_or_on = 1;
                }
            }
            int needed = in.committing || (u >= 0 && !free_or_on);
            CHECK(needed);
            continue;
        }
        CHECK(p.eng_of[0] != p.eng_of[1]);
        CHECK(p.eng_of[0] < 2u && p.eng_of[1] < 2u);
        for (int k = 0; k < 2; k++) {
            if (in.audible[k]) {
                uint8_t e = p.eng_of[k];
                /* heard engine only when it plays this capture on (then no warm-up) */
                if (in.heard[e]) CHECK(in.holds[e][k] && p.warm_eng != e);
                if (p.path == NAM_PLAN_FADE) CHECK(in.heard[e] && in.holds[e][k]);
                if (p.path == NAM_PLAN_PREWARM && !in.heard[e]) CHECK(p.warm_eng == e && p.warm_load == !in.holds[e][k]);
                CHECK(!p.late[k]);
            } else {
                CHECK(p.late[k] == in.want[k]);
                if (p.late[k]) CHECK(p.late_load[k] == !in.holds[p.eng_of[k]][k]);
            }
        }
        if (!in.audible[0] && !in.audible[1]) CHECK(p.path == NAM_PLAN_FADE && p.eng_of[0] == in.cur_eng_of[0]);
    }
    printf("  %d combinations\n", n);
}

int main(void) {
    test_issue_25();
    test_same_capture_plays_on();
    test_free_engine_holding_capture();
    test_reloads();
    test_two_nams();
    test_all_off();
    test_every_combination();
    printf(g_failed ? "nam_plan: FAILED\n" : "nam_plan: all passed\n");
    return g_failed;
}
