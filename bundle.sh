#!/bin/sh
# Builds a release binary and wraps it in target/gitnoob.app (bundle id dev.gitnoob.app, so it
# shares its settings folder and keychain entries with the Tauri app it replaces).
# --install copies it to ~/Applications. BIN=<path> wraps that binary instead of building one
# (the release workflow passes the universal one).
set -e
cd "$(dirname "$0")"
VERSION=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
if [ -z "$BIN" ]; then
  cargo build --release
  BIN="${CARGO_TARGET_DIR:-target}/release/gitnoob"
fi
APP="target/gitnoob.app"
rm -rf "$APP" && mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources"
cp "$BIN" "$APP/Contents/MacOS/gitnoob"
cp src-tauri/icons/icon.icns "$APP/Contents/Resources/AppIcon.icns"
cat > "$APP/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
  <key>CFBundleName</key><string>gitnoob</string>
  <key>CFBundleDisplayName</key><string>gitnoob</string>
  <key>CFBundleIdentifier</key><string>dev.gitnoob.app</string>
  <key>CFBundleIconFile</key><string>AppIcon</string>
  <key>CFBundleExecutable</key><string>gitnoob</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleShortVersionString</key><string>$VERSION</string>
  <key>CFBundleVersion</key><string>$VERSION</string>
  <key>NSHighResolutionCapable</key><true/>
  <key>NSSupportsAutomaticGraphicsSwitching</key><true/>
  <key>LSMinimumSystemVersion</key><string>12.0</string>
  <key>LSApplicationCategoryType</key><string>public.app-category.developer-tools</string>
</dict></plist>
PLIST
codesign --force --deep -s - "$APP" >/dev/null 2>&1
echo "Built $APP ($VERSION)"
if [ "$1" = "--install" ]; then
  DEST="$HOME/Applications/gitnoob.app"
  rm -rf "$DEST"
  mkdir -p "$HOME/Applications"
  cp -R "$APP" "$DEST"
  /System/Library/Frameworks/CoreServices.framework/Frameworks/LaunchServices.framework/Support/lsregister -f "$DEST"
  echo "Installed to $DEST"
fi
