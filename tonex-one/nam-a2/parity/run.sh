#!/bin/sh
# Full parity run from Git Bash on Windows (or Linux): manifest → C reference → Rust compare.
#   sh run.sh                 all cases
#   PARITY_FILTER=gate sh run.sh
set -eu
here=$(cd "$(dirname "$0")" && pwd)
cd "$here"
cargo run -q --bin manifest
# PARITY_FW_REV=<rev>: build the reference from that committed firmware instead of the working
# tree (the main checkout's fw/ may hold someone's work in progress).
if [ -n "${PARITY_FW_REV:-}" ]; then
    rm -rf out/fw && mkdir -p out/fw
    git -C .. archive "$PARITY_FW_REV" fw | tar -x -C out
    export PARITY_FW_DIR=out/fw
fi
if command -v gcc >/dev/null 2>&1 && [ "$(uname -s)" = Linux ]; then
    PARITY_FW="${PARITY_FW_DIR:+$here/$PARITY_FW_DIR}" sh c/build.sh "$here/out"
else
    wpath=$(wsl -d "${PARITY_WSL:-kali-linux}" wslpath -a "$(cygpath -m "$here")")
    fwarg=""
    [ -n "${PARITY_FW_DIR:-}" ] && fwarg="PARITY_FW=$wpath/$PARITY_FW_DIR"
    MSYS_NO_PATHCONV=1 wsl -d "${PARITY_WSL:-kali-linux}" -- env $fwarg sh "$wpath/c/build.sh" "$wpath/out"
fi
cargo test -q --test parity -- --nocapture
