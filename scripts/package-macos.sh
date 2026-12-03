#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
MANIFEST="$ROOT_DIR/tonex-one/software/Cargo.toml"
BIN_NAME="tonex-one-software"
APP_NAME="OpenRig for ToneX One"
BUNDLE_ID="fun.askit.openrig.tonex-one"

# Extract workspace version from tonex-one/software/Cargo.toml (fallback: 1.2.17)
VERSION="$(
    awk -F'"' '/^version[[:space:]]*=/{print $2; exit}' "$MANIFEST"
)"
VERSION="${VERSION:-1.2.17}"

echo "Building $APP_NAME v$VERSION (release)..."
cargo build --release --manifest-path "$MANIFEST" -p "$BIN_NAME"

BIN_PATH="$ROOT_DIR/tonex-one/software/target/release/$BIN_NAME"
if [[ ! -f "$BIN_PATH" ]]; then
    echo "Error: compiled binary not found at $BIN_PATH" >&2
    exit 1
fi

DIST_DIR="$ROOT_DIR/dist"
APP_DIR="$DIST_DIR/$APP_NAME.app"
CONTENTS_DIR="$APP_DIR/Contents"
MACOS_DIR="$CONTENTS_DIR/MacOS"
RESOURCES_DIR="$CONTENTS_DIR/Resources"

rm -rf "$APP_DIR"
mkdir -p "$MACOS_DIR" "$RESOURCES_DIR"

cp "$BIN_PATH" "$MACOS_DIR/$BIN_NAME"
chmod +x "$MACOS_DIR/$BIN_NAME"

# Generate AppIcon.icns automatically if a logo PNG/ICO exists and macOS icon tools are available
ICON_SRC=""
for candidate in \
    "$ROOT_DIR/tonex-one/software/assets/logo/icon-512.png" \
    "$ROOT_DIR/tonex-one/software/assets/logo/icon-256.png" \
    "$ROOT_DIR/tonex-one/software/assets/logo/app.ico"; do
    if [[ -f "$candidate" ]]; then
        ICON_SRC="$candidate"
        break
    fi
done

ICON_PLIST_ENTRY=""
if [[ -n "$ICON_SRC" ]]; then
    if command -v sips >/dev/null 2>&1 && command -v iconutil >/dev/null 2>&1; then
        TMP_DIR="$(mktemp -d)"
        trap 'rm -rf "$TMP_DIR"' EXIT
        ICONSET_DIR="$TMP_DIR/AppIcon.iconset"
        mkdir -p "$ICONSET_DIR"

        # Convert source image to PNG first if it is an .ico
        SRC_PNG="$ICON_SRC"
        if [[ "$ICON_SRC" == *.ico ]]; then
            SRC_PNG="$TMP_DIR/source.png"
            sips -s format png "$ICON_SRC" --out "$SRC_PNG" >/dev/null
        fi

        for size in 16 32 128 256 512; do
            sips -z "$size" "$size" "$SRC_PNG" --out "$ICONSET_DIR/icon_${size}x${size}.png" >/dev/null
            dbl=$((size * 2))
            sips -z "$dbl" "$dbl" "$SRC_PNG" --out "$ICONSET_DIR/icon_${size}x${size}@2x.png" >/dev/null
        done

        iconutil -c icns "$ICONSET_DIR" -o "$RESOURCES_DIR/AppIcon.icns"
        ICON_PLIST_ENTRY="    <key>CFBundleIconFile</key>
    <string>AppIcon</string>"
        echo "Generated $RESOURCES_DIR/AppIcon.icns from $ICON_SRC"
    else
        echo "Note: sips/iconutil not available on this host; skipping AppIcon.icns generation."
    fi
fi

cat > "$CONTENTS_DIR/Info.plist" <<EOF
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>CFBundleDevelopmentRegion</key>
    <string>en</string>
    <key>CFBundleDisplayName</key>
    <string>$APP_NAME</string>
    <key>CFBundleExecutable</key>
    <string>$BIN_NAME</string>
    <key>CFBundleIdentifier</key>
    <string>$BUNDLE_ID</string>
    <key>CFBundleInfoDictionaryVersion</key>
    <string>6.0</string>
    <key>CFBundleName</key>
    <string>$APP_NAME</string>
    <key>CFBundlePackageType</key>
    <string>APPL</string>
    <key>CFBundleShortVersionString</key>
    <string>$VERSION</string>
    <key>CFBundleVersion</key>
    <string>$VERSION</string>
${ICON_PLIST_ENTRY:+$ICON_PLIST_ENTRY
}    <key>LSMinimumSystemVersion</key>
    <string>11.0</string>
    <key>NSHighResolutionCapable</key>
    <true/>
</dict>
</plist>
EOF

echo "Created macOS app bundle: $APP_DIR"
echo "Run with: open \"$APP_DIR\""
