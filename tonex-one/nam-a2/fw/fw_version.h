/* The firmware version the pedal reports: PING reply 0x41 (bytes 5, 6 and 21) and HELLO_REPLY 0x65
 * (controller_proto.h). Bump FW_VERSION_PATCH with every new build that ships (AGENTS.md: a built
 * version number is never reused). */
#ifndef FW_VERSION_H
#define FW_VERSION_H

#define FW_VERSION_MAJOR 1u
#define FW_VERSION_MINOR 4u
#define FW_VERSION_PATCH 18u

/* A board's own test build (PING byte 24): the full-size TONEX Pedal's pre-releases were
 * "v1.3.74-pedal.1" .. "pedal.9". 0 = a release build, as v1.3.75 is on both pedals (it reports a
 * higher version than every pedal.N, so their apps offer it as an update). Count up again from the
 * last one used (10 on the TONEX Pedal, 23 on the ToneX One) for a new test build; never reuse one. */
#define FW_BOARD_BUILD 0u

#endif
