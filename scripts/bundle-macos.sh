#!/usr/bin/env bash
# Build the release binary and wrap it in a macOS .app bundle.
#
#   ./scripts/bundle-macos.sh                         # host architecture -> target/release/Tern.app
#   ./scripts/bundle-macos.sh x86_64-apple-darwin     # Intel             -> target/x86_64-apple-darwin/release/Tern.app
#   ./scripts/bundle-macos.sh aarch64-apple-darwin    # Apple silicon     -> target/aarch64-apple-darwin/release/Tern.app
set -euo pipefail
cd "$(dirname "$0")/.."
TARGET=${1:-}
# The host binary draws the app icon, so it is built in every case.
cargo build --release -p tern
if [ -n "$TARGET" ]; then
  cargo build --release -p tern --target "$TARGET"
  OUT=target/$TARGET/release
else
  OUT=target/release
fi
APP=$OUT/Tern.app
rm -rf "$APP"
mkdir -p "$APP/Contents/MacOS"
mkdir -p "$APP/Contents/Resources"
cp "$OUT/tern" "$APP/Contents/MacOS/"
# App icon generated from the logo drawn in code.
ICONSET=$(mktemp -d)/AppIcon.iconset
mkdir -p "$ICONSET"
for s in 16 32 64 128 256 512 1024; do
  target/release/tern --write-icon "$ICONSET/tmp_$s.png" "$s"
done
for s in 16 32 128 256 512; do
  cp "$ICONSET/tmp_$s.png" "$ICONSET/icon_${s}x${s}.png"
  cp "$ICONSET/tmp_$((s * 2)).png" "$ICONSET/icon_${s}x${s}@2x.png"
done
rm "$ICONSET"/tmp_*.png
iconutil -c icns "$ICONSET" -o "$APP/Contents/Resources/AppIcon.icns"
VERSION=$(grep -m1 '^version' Cargo.toml | sed 's/.*"\(.*\)"/\1/')
cat > "$APP/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
  <key>CFBundleIconFile</key><string>AppIcon</string>
  <key>CFBundleExecutable</key><string>tern</string>
  <key>CFBundleIdentifier</key><string>dev.tern.app</string>
  <key>CFBundleName</key><string>Tern</string>
  <key>CFBundleDisplayName</key><string>Tern</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleShortVersionString</key><string>${VERSION}</string>
  <key>CFBundleVersion</key><string>${VERSION}</string>
  <key>LSMinimumSystemVersion</key><string>11.0</string>
  <key>NSHighResolutionCapable</key><true/>
</dict></plist>
PLIST
echo "Created $APP"
