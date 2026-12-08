#!/bin/bash
# Runs cargo for the core workspace inside WSL with a Linux-only target dir, a user-local
# libdbus-1-dev (for the `rtkit` feature; see docs/linux-audio-testing.md) and the private
# PulseAudio from pulse-null-sink.sh.  Usage: scripts/wsl/cargo.sh test -p openrig-audio
export PKG_CONFIG_PATH=$HOME/devlibs/root/usr/lib/x86_64-linux-gnu/pkgconfig${PKG_CONFIG_PATH:+:$PKG_CONFIG_PATH}
export CARGO_TARGET_DIR=${CARGO_TARGET_DIR:-$HOME/openrig-target}
export LIBRARY_PATH=$HOME/devlibs/root/usr/lib/x86_64-linux-gnu${LIBRARY_PATH:+:$LIBRARY_PATH}
source "$HOME/.cargo/env" 2>/dev/null
export PULSE_SERVER=${PULSE_SERVER:-unix:$HOME/pa-test/native}
cd "$(dirname "$0")/../../../.." || exit 1
exec cargo "$@" 2>&1
