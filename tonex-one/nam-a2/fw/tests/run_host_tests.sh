#!/bin/sh
# Builds and runs the firmware's host unit tests with the system gcc (Linux / WSL / macOS).
# --gc-sections: a test that includes a firmware file links only the code it reaches.
# -Wno-attributes: the ARM-only long_call on cold code (cold.h) means nothing on the host.
set -eu
dir=$(cd "$(dirname "$0")" && pwd)
out=${TMPDIR:-/tmp}/openrig-fw-tests
mkdir -p "$out"
for t in "$dir"/test_*.c; do
    name=$(basename "$t" .c)
    gcc -std=c11 -O1 -g -Wall -Wextra -Wno-unused-function -Wno-attributes -fsanitize=address,undefined \
        -ffunction-sections -Wl,--gc-sections \
        -o "$out/$name" "$t" -lm
    "$out/$name"
done
