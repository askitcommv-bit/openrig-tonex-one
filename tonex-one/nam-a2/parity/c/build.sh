#!/bin/sh
# Builds and runs the reference generator (Linux / WSL gcc). Usage: sh c/build.sh <out-dir>
# Strict IEEE float (no -ffast-math, no FMA contraction) so the reference is the C code's intent,
# exactly what a faithful Rust port computes on x86-64.
set -eu
here=$(cd "$(dirname "$0")" && pwd)
out=$1
# Objects per output folder, so parallel worktrees never share a build.
tmp=/tmp/openrig-parity-$(printf %s "$out" | md5sum | cut -c1-12)
mkdir -p "$out/ref" "$tmp"
fw="${PARITY_FW:-$here/../../fw}"
CF="-std=gnu11 -O2 -ffp-contract=off -fno-fast-math -msse2 -mno-fma -Wno-attributes -w -I$fw"
objs=""
for f in fx fx_plate comp acoustic freeze amp_sim cab_ir; do
    gcc $CF -c "$fw/$f.c" -o $tmp/fw_$f.o
    objs="$objs $tmp/fw_$f.o"
done
gcc $CF -o $tmp/gen "$here"/gen.c "$here"/stubs.c "$here"/fam_*.c $objs -lm
$tmp/gen "$out"
