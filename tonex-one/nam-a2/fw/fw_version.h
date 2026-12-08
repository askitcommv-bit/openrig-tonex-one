/* The firmware version the pedal reports: PING reply 0x41 (bytes 5, 6 and 21) and HELLO_REPLY 0x65
 * (controller_proto.h). Bump FW_VERSION_PATCH with every new build that ships (AGENTS.md: a built
 * version number is never reused). */
#ifndef FW_VERSION_H
#define FW_VERSION_H

#define FW_VERSION_MAJOR 1u
#define FW_VERSION_MINOR 3u
#define FW_VERSION_PATCH 49u

#endif
