#!/usr/bin/env bash
# Build the release binary and wrap it in a macOS .app bundle.
set -euo pipefail
cd "$(dirname "$0")/.."
cargo build --release -p postman-rust
APP=target/release/Postman-Rust.app
rm -rf "$APP"
mkdir -p "$APP/Contents/MacOS"
cp target/release/postman-rust "$APP/Contents/MacOS/"
VERSION=$(grep -m1 '^version' Cargo.toml | sed 's/.*"\(.*\)"/\1/')
cat > "$APP/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
  <key>CFBundleExecutable</key><string>postman-rust</string>
  <key>CFBundleIdentifier</key><string>dev.postman-rust.app</string>
  <key>CFBundleName</key><string>Postman-Rust</string>
  <key>CFBundleDisplayName</key><string>Postman-Rust</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleShortVersionString</key><string>${VERSION}</string>
  <key>CFBundleVersion</key><string>${VERSION}</string>
  <key>LSMinimumSystemVersion</key><string>11.0</string>
  <key>NSHighResolutionCapable</key><true/>
</dict></plist>
PLIST
echo "Created $APP"
