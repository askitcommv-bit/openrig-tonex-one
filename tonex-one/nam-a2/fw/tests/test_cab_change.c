/* Host unit tests for a cab that starts playing something else (fw/cab_change.h). */
#include <stdio.h>

#include "../cab_change.h"

static int g_failed;
#define CHECK(cond) do { if (!(cond)) { printf("  FAIL %s:%d  %s\n", __FILE__, __LINE__, #cond); g_failed = 1; } } while (0)

#define LIMIT 1000u

int main(void) {
    cab_change_t c = { 0 };
    CHECK(!cab_change_waits(&c, 0) && !cab_change_waits(&c, 1));
    CHECK(!cab_change_may_build(&c, 0u, 5000u, LIMIT)); /* nothing asked for */

    /* An IR for Cab 1: it waits for the fade-out, Cab 2 plays on */
    cab_change_ask(&c, 1u, 100u);
    CHECK(cab_change_waits(&c, 0) && !cab_change_waits(&c, 1));
    CHECK(!cab_change_may_build(&c, 3u, 200u, LIMIT)); /* still heard */
    CHECK(cab_change_may_build(&c, 2u, 200u, LIMIT));  /* only Cab 2 is */
    c.phase = CAB_BUILDING;
    CHECK(!cab_change_may_build(&c, 0u, 300u, LIMIT)); /* under way */
    CHECK(cab_change_waits(&c, 0));                    /* silent until it is in */
    cab_change_done(&c);
    CHECK(!cab_change_waits(&c, 0) && c.phase == CAB_AT_REST);

    /* A long IR takes both cabs' memory: both must be silent first */
    cab_change_ask(&c, 3u, 0u);
    CHECK(!cab_change_may_build(&c, 2u, 10u, LIMIT));
    CHECK(cab_change_may_build(&c, 0u, 10u, LIMIT));
    cab_change_done(&c);

    /* The chain doesn't run the block (it never fades out): the change is made after the limit, also
     * when the cycle counter wraps in between */
    cab_change_ask(&c, 1u, 0xFFFFFF00u);
    CHECK(!cab_change_may_build(&c, 1u, 0xFFFFFF00u + LIMIT, LIMIT));
    CHECK(cab_change_may_build(&c, 1u, 0xFFFFFF00u + LIMIT + 1u, LIMIT));

    /* Another change while one is built: both cabs, from the start */
    c.phase = CAB_BUILDING;
    cab_change_ask(&c, 2u, 500u);
    CHECK(c.units == 3u && c.phase == CAB_ASKED);

    /* A preset switch takes it over; the cab stays silent until the switch has put its own in */
    cab_change_to_switch(&c);
    CHECK(!cab_change_may_build(&c, 0u, 600u, LIMIT) && cab_change_waits(&c, 0));
    cab_change_switched(&c);
    CHECK(!c.units && c.phase == CAB_AT_REST);

    /* An IR loaded into the new preset while the switch runs isn't lost */
    cab_change_ask(&c, 1u, 0u);
    cab_change_to_switch(&c);
    cab_change_ask(&c, 1u, 700u);
    cab_change_switched(&c);
    CHECK(cab_change_waits(&c, 0) && cab_change_may_build(&c, 0u, 800u, LIMIT));

    /* A switch with nothing waiting changes nothing */
    cab_change_done(&c);
    cab_change_to_switch(&c);
    CHECK(c.phase == CAB_AT_REST);

    printf("%s\n", g_failed ? "cab_change: FAILED" : "cab_change: ok");
    return g_failed;
}
