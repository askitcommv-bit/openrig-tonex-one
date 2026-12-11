#!/bin/sh
# Release hygiene shared by every OpenRig app's macOS/Linux packaging script (source it).
#
#   . "$workspace/core/packaging/release-hygiene.sh"
#   release_path_remap "$workspace"            # before `cargo build --release`
#   assert_no_local_paths "$workspace" bin...  # before packaging
#
# Release binaries must not carry the builder's local paths (workspace, home, cargo home):
# scanners pull them out of published files and request them as URLs.

_release_prefixes() {
    # Ordered broad -> specific: rustc applies the LAST matching --remap-path-prefix.
    printf '%s\t~\n' "$HOME"
    printf '%s\tcargo\n' "${CARGO_HOME:-$HOME/.cargo}"
    printf '%s\trustup\n' "${RUSTUP_HOME:-$HOME/.rustup}"
    printf '%s\topenrig\n' "$(cd "$1" && pwd -P)"
}

release_path_remap() {
    if [ -n "${RUSTFLAGS:-}" ]; then
        echo "RUSTFLAGS is set; release-hygiene sets CARGO_ENCODED_RUSTFLAGS and would ignore it" >&2
        return 1
    fi
    sep=$(printf '\037')
    flags=""
    tab=$(printf '\t')
    while IFS="$tab" read -r from to; do
        flags="${flags:+$flags$sep}--remap-path-prefix=$from=$to"
    done <<EOF
$(_release_prefixes "$1")
EOF
    export CARGO_ENCODED_RUSTFLAGS="$flags"
}

assert_no_local_paths() {
    ws=$1
    shift
    tab=$(printf '\t')
    found=0
    for bin in "$@"; do
        leak=0
        while IFS="$tab" read -r from _to; do
            [ ${#from} -ge 4 ] || continue
            if grep -a -F -i -q -- "$from" "$bin"; then
                echo "Refusing to package $bin: it contains the local path '$from'" >&2
                leak=1
            fi
        done <<EOF
$(_release_prefixes "$ws")
EOF
        if [ "$leak" -eq 0 ]; then echo "No local paths in $(basename "$bin")"; else found=1; fi
    done
    return "$found"
}
