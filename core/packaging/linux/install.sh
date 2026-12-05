#!/usr/bin/env sh
# OpenRig Linux installer, shared by every OpenRig app built from source.
#
# Installs an app for the current user (no root needed): binary in ~/.local/bin, icon in the
# hicolor theme, and an applications-menu entry. Optionally (with sudo) installs a udev rule
# so the app can open its USB device without root.
#
# Device-agnostic: each app passes its own binary, id, name, icon and USB IDs.
#
#   core/packaging/linux/install.sh --binary PATH --id ID --name NAME --icon PNG [--comment TEXT]
#   core/packaging/linux/install.sh --id ID --udev VID:PID [--udev VID:PID ...]
#   core/packaging/linux/install.sh --id ID --uninstall
#
# Run it again after each rebuild: the menu starts the copy in ~/.local/bin.
set -eu

die() { echo "install.sh: $*" >&2; exit 1; }

binary= id= name= icon= comment= uninstall=0 udev=
while [ $# -gt 0 ]; do
    case "$1" in
        --binary) binary=${2:?}; shift 2 ;;
        --id) id=${2:?}; shift 2 ;;
        --name) name=${2:?}; shift 2 ;;
        --icon) icon=${2:?}; shift 2 ;;
        --comment) comment=${2:?}; shift 2 ;;
        --udev) udev="$udev ${2:?}"; shift 2 ;;
        --uninstall) uninstall=1; shift ;;
        -h|--help) sed -n '2,15p' "$0" | sed 's/^# \{0,1\}//'; exit 0 ;;
        *) die "unknown option: $1 (see --help)" ;;
    esac
done

[ -n "$id" ] || die "--id is required"
case "$id" in *[!a-z0-9-]*) die "--id must be lowercase letters, digits and dashes" ;; esac

data=${XDG_DATA_HOME:-$HOME/.local/share}
bin_path=$HOME/.local/bin/$id
desktop_path=$data/applications/$id.desktop
rule_path=/etc/udev/rules.d/99-$id.rules

refresh_menu() {
    command -v update-desktop-database >/dev/null 2>&1 && update-desktop-database -q "$data/applications" || true
    command -v gtk-update-icon-cache >/dev/null 2>&1 && gtk-update-icon-cache -q -t "$data/icons/hicolor" 2>/dev/null || true
}

if [ "$uninstall" = 1 ]; then
    rm -f "$bin_path" "$desktop_path" "$data"/icons/hicolor/*/apps/"$id".png
    refresh_menu
    [ -f "$rule_path" ] && sudo rm -f "$rule_path" && sudo udevadm control --reload-rules
    echo "Removed $id."
    exit 0
fi

[ -n "$binary$udev" ] || die "nothing to do: pass --binary (install the app) and/or --udev (USB access)"

if [ -n "$binary" ]; then
    [ -n "$name" ] || die "--name is required with --binary"
    [ -n "$icon" ] || die "--icon is required with --binary"
    [ -x "$binary" ] || die "binary not found or not executable: $binary (build it first)"
    [ -f "$icon" ] || die "icon not found: $icon"

    # Icon size from the PNG header (width, bytes 16-19), so it lands in the right hicolor folder.
    size=$(od -An -tu1 -j18 -N2 "$icon" | awk '{print $1 * 256 + $2}')
    case "$size" in 16|22|24|32|48|64|96|128|256|512|1024) ;; *) size=512 ;; esac

    install -Dm755 "$binary" "$bin_path"
    install -Dm644 "$icon" "$data/icons/hicolor/${size}x${size}/apps/$id.png"
    {
        echo "[Desktop Entry]"
        echo "Type=Application"
        echo "Name=$name"
        [ -n "$comment" ] && echo "Comment=$comment"
        echo "Exec=$bin_path"
        echo "Icon=$id"
        echo "Categories=AudioVideo;Audio;Music;"
        echo "Terminal=false"
    } | install -Dm644 /dev/stdin "$desktop_path"
    if command -v desktop-file-validate >/dev/null 2>&1; then desktop-file-validate "$desktop_path"; fi
    refresh_menu
    echo "Installed $name: find it in your applications menu, or run $bin_path"
fi

if [ -n "$udev" ]; then
    rules=
    for pair in $udev; do
        vid=${pair%%:*} pid=${pair#*:}
        case "$vid$pid" in *[!0-9a-f]*) die "--udev needs lowercase hex VID:PID, got $pair" ;; esac
        [ ${#vid} = 4 ] && [ ${#pid} = 4 ] || die "--udev needs 4-digit VID:PID, got $pair"
        # hidraw for HID transports, usb for libusb/raw USB access.
        rules="${rules}SUBSYSTEM==\"hidraw\", ATTRS{idVendor}==\"$vid\", ATTRS{idProduct}==\"$pid\", MODE=\"0666\"
SUBSYSTEM==\"usb\", ATTR{idVendor}==\"$vid\", ATTR{idProduct}==\"$pid\", MODE=\"0666\"
"
    done
    printf '%s' "$rules" | sudo tee "$rule_path" >/dev/null
    sudo udevadm control --reload-rules && sudo udevadm trigger
    echo "USB access rule installed: $rule_path (unplug and replug the device)"
fi
