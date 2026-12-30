#!/bin/sh
# Builds and runs the firmware's host unit tests with the system gcc (Linux / WSL / macOS).
# --gc-sections: a test that includes a firmware file links only the code it reaches.
# -Wno-attributes: the ARM-only long_call on cold code (cold.h) means nothing on the host.
set -eu
dir=$(cd "$(dirname "$0")" && pwd)
out=${TMPDIR:-/tmp}/openrig-fw-tests-$$
trap 'rm -rf "$out"' EXIT INT TERM
mkdir -p "$out"
cd "$dir" # some tests read a source file or a capture next to them
# test_tempmon.c defines HOST_TEST locally to exclude the TEMPMON registers.
for t in "$dir"/test_*.c; do
    name=$(basename "$t" .c)
    gcc -std=c11 -O1 -g -Wall -Wextra -Wno-unused-function -Wno-attributes -fsanitize=address,undefined \
        -fno-sanitize-recover=undefined -ffunction-sections -Wl,--gc-sections \
        -o "$out/$name" "$t" -lm
    "$out/$name"
done
# Also exercise Low Latency (12-sample) mode for the background YIN tuner and volume smoothing tests.
gcc -std=c11 -O1 -g -Wall -Wextra -Wno-unused-function -Wno-attributes -fsanitize=address,undefined \
    -fno-sanitize-recover=undefined -ffunction-sections -Wl,--gc-sections \
    -DDSP_BLOCK_SIZE=12 -o "$out/test_tuner_12" "$dir/test_tuner.c" -lm
"$out/test_tuner_12"
gcc -std=c11 -O1 -g -Wall -Wextra -Wno-unused-function -Wno-attributes -fsanitize=address,undefined \
    -fno-sanitize-recover=undefined -ffunction-sections -Wl,--gc-sections \
    -DDSP_BLOCK_SIZE=12 -o "$out/test_volume_smooth_12" "$dir/test_volume_smooth.c" -lm
"$out/test_volume_smooth_12"
gcc -std=c11 -O1 -g -Wall -Wextra -Wno-unused-function -Wno-attributes -fsanitize=address,undefined \
    -fno-sanitize-recover=undefined -ffunction-sections -Wl,--gc-sections \
    -DDSP_BLOCK_SIZE=12 -o "$out/test_cab_bass_12" "$dir/test_cab_bass.c" -lm
"$out/test_cab_bass_12"
gcc -std=c11 -O1 -g -Wall -Wextra -Wno-unused-function -Wno-attributes -fsanitize=address,undefined \
    -fno-sanitize-recover=undefined -ffunction-sections -Wl,--gc-sections \
    -DDSP_BLOCK_SIZE=12 -o "$out/test_ac200_phase_12" "$dir/test_ac200_phase.c" -lm
"$out/test_ac200_phase_12"
# The IR Reverb with the block size chosen at run time (12 then 48 frames): the 24 kHz engine, and the
# TONEX Pedal's full-rate one with its 16 ms wet delay.
gcc -std=c11 -O1 -g -Wall -Wextra -Wno-unused-function -Wno-attributes -fsanitize=address,undefined \
    -fno-sanitize-recover=undefined -ffunction-sections -Wl,--gc-sections \
    -DDSP_RUNTIME_AUDIO_MODE=1 -o "$out/test_conv_rev_rt" "$dir/test_conv_rev.c" -lm
"$out/test_conv_rev_rt"
gcc -std=c11 -O1 -g -Wall -Wextra -Wno-unused-function -Wno-attributes -fsanitize=address,undefined \
    -fno-sanitize-recover=undefined -ffunction-sections -Wl,--gc-sections \
    -DDSP_RUNTIME_AUDIO_MODE=1 -DCR_D=1 -DCR_FIRST=2 -o "$out/test_conv_rev_rt_full" "$dir/test_conv_rev.c" -lm
"$out/test_conv_rev_rt_full"
