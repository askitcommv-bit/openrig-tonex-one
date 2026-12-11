#!/bin/sh
# The TONE3000 publishable key in an OpenRig app's macOS/Linux release (source it), used next to
# release-hygiene.sh:
#
#   . "$workspace/core/packaging/tone3000-key.sh"
#   tone3000_import_key "$root"                 # before `cargo build --release`
#   tone3000_assert_key_baked bin...            # after it, before packaging
#
# The key comes from TONE3000_PUBLISHABLE_KEY when it is already set (a CI secret), otherwise from
# $root/tone3000.key (gitignored, one line: t3k_pub_...). The app bakes it in with
# pod_tone3000::key::built_in(); pod-tone3000's build script refuses anything but a publishable key.
#
# A release without a key is refused: its TONE3000 sign-in would need every user to paste a key.
# Build one on purpose with `tone3000_import_key "$root" --allow-no-key` (or
# OPENRIG_ALLOW_NO_TONE3000_KEY=1). Plain `cargo build --release` from source never needs a key.
#
# The key is never printed, and never put on a command line (other processes can read those):
# it only goes through shell builtins and stdin.

# Prints why "$1" can't be baked in (and fails), or nothing. Same rules as pod_tone3000::key::check.
tone3000_check_key() {
    _k=$1
    _lower=$(printf '%s' "$_k" | tr 'A-Z' 'a-z')
    case "$_lower" in
        "") echo "it is empty"; return 1 ;;
        t3k_sec_* | t3k_cs_* | *_secret*)
            echo "that is a secret key: never put it in an app. Use the publishable key (t3k_pub_...)"
            return 1 ;;
    esac
    case "$_k" in
        t3k_pub_?*) ;;
        *) echo "a TONE3000 publishable key starts with t3k_pub_"; return 1 ;;
    esac
    if printf '%s' "$_k" | LC_ALL=C grep -q '[^!-~]'; then
        echo "a TONE3000 publishable key starts with t3k_pub_"
        return 1
    fi
    return 0
}

# Strips line breaks and surrounding blanks.
_tone3000_trim() {
    tr -d '\r\n' | sed -e 's/^[[:space:]]*//' -e 's/[[:space:]]*$//'
}

# Exports TONE3000_PUBLISHABLE_KEY for the build; fails without a key unless allowed.
tone3000_import_key() {
    _root=$1
    _allow=0
    [ "${2:-}" = "--allow-no-key" ] && _allow=1
    [ "${OPENRIG_ALLOW_NO_TONE3000_KEY:-}" = "1" ] && _allow=1
    _source=TONE3000_PUBLISHABLE_KEY
    _key=$(printf '%s' "${TONE3000_PUBLISHABLE_KEY:-}" | _tone3000_trim)
    if [ -z "$_key" ] && [ -f "$_root/tone3000.key" ]; then
        _source="$_root/tone3000.key"
        _key=$(_tone3000_trim < "$_root/tone3000.key")
    fi
    if [ -z "$_key" ]; then
        if [ "$_allow" -eq 1 ]; then
            unset TONE3000_PUBLISHABLE_KEY
            echo "warning: building WITHOUT a TONE3000 key (allowed): users will have to paste their own publishable key" >&2
            return 0
        fi
        echo "No TONE3000 key: put the publishable key (t3k_pub_...) in $_root/tone3000.key or set TONE3000_PUBLISHABLE_KEY." >&2
        echo "To release without TONE3000 sign-in on purpose, pass --allow-no-key (or set OPENRIG_ALLOW_NO_TONE3000_KEY=1)." >&2
        return 1
    fi
    if ! _why=$(tone3000_check_key "$_key"); then
        echo "$_source: $_why" >&2
        return 1
    fi
    TONE3000_PUBLISHABLE_KEY=$_key
    export TONE3000_PUBLISHABLE_KEY
    echo "TONE3000 publishable key from $_source (not shown)"
}

# Refuses binaries built with a key that don't carry it (GitHub issue #5: a build with a blank
# client_id). Skipped only when tone3000_import_key allowed a release without a key.
tone3000_assert_key_baked() {
    if [ -z "${TONE3000_PUBLISHABLE_KEY:-}" ]; then
        echo "warning: no TONE3000 key in this build (allowed): not checking $*" >&2
        return 0
    fi
    _missing=0
    for _bin in "$@"; do
        # The key reaches grep as a pattern on stdin, not as an argument.
        if printf '%s\n' "$TONE3000_PUBLISHABLE_KEY" | grep -a -F -q -f /dev/stdin -- "$_bin"; then
            echo "TONE3000 publishable key present in $(basename "$_bin")"
        else
            echo "Refusing to package $_bin: TONE3000_PUBLISHABLE_KEY was set but the key is not in the binary" >&2
            echo "(sign-in would send a blank client_id). Does the app read pod_tone3000::key::built_in()?" >&2
            _missing=1
        fi
    done
    return "$_missing"
}
