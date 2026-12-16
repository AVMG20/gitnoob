#!/usr/bin/env bash
# Builds a release of the app for the OS this runs on and packs it into a folder (dist/ unless
# given), named the way the release workflow and the updaters expect:
#
#   macOS    gitnoob_<v>_universal.dmg and gitnoob_universal.app.tar.gz (the update bundle)
#   Linux    gitnoob_<v>_amd64.AppImage (also the update bundle) and gitnoob_<v>_amd64.deb
#   Windows  gitnoob_<v>_x64-setup.exe (also the update bundle)
#
# Signing the update bundles is a separate step (`tauri signer sign`, in the workflow).
set -euo pipefail
cd "$(dirname "$0")/.."
OUT=$(mkdir -p "${1:-dist}" && cd "${1:-dist}" && pwd)
VERSION=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
TARGET=${CARGO_TARGET_DIR:-target}
ICONS=src-tauri/icons

desktop_entry() {
  cat <<DESKTOP
[Desktop Entry]
Type=Application
Name=gitnoob
Comment=An open-source Git client
Exec=$1
Icon=gitnoob
Categories=Development;RevisionControl;
Terminal=false
StartupWMClass=gitnoob
DESKTOP
}

case "$(uname -s)" in
Darwin)
  cargo build --release --target aarch64-apple-darwin
  cargo build --release --target x86_64-apple-darwin
  mkdir -p "$TARGET/universal"
  lipo -create -output "$TARGET/universal/gitnoob" \
    "$TARGET/aarch64-apple-darwin/release/gitnoob" "$TARGET/x86_64-apple-darwin/release/gitnoob"
  BIN="$TARGET/universal/gitnoob" ./bundle.sh
  # No AppleDouble files in the archive: the updaters unpack it as is.
  COPYFILE_DISABLE=1 tar -czf "$OUT/gitnoob_universal.app.tar.gz" -C target gitnoob.app
  stage=$(mktemp -d)
  cp -R target/gitnoob.app "$stage/"
  ln -s /Applications "$stage/Applications"
  hdiutil create -volname gitnoob -srcfolder "$stage" -ov -format UDZO "$OUT/gitnoob_${VERSION}_universal.dmg" >/dev/null
  rm -rf "$stage"
  ;;

Linux)
  cargo build --release
  bin="$TARGET/release/gitnoob"

  # AppImage: the binary, a launcher, the desktop entry and the icon. The libraries come from
  # the system (the .deb names them); it is built on an older Ubuntu so its glibc floor is low.
  appdir=$(mktemp -d)/gitnoob.AppDir
  mkdir -p "$appdir/usr/bin"
  cp "$bin" "$appdir/usr/bin/gitnoob"
  cp "$ICONS/128x128.png" "$appdir/gitnoob.png"
  desktop_entry gitnoob > "$appdir/gitnoob.desktop"
  printf '#!/bin/sh\nexec "$(dirname "$(readlink -f "$0")")/usr/bin/gitnoob" "$@"\n' > "$appdir/AppRun"
  chmod +x "$appdir/AppRun"
  tool="$TARGET/appimagetool"
  if [ ! -x "$tool" ]; then
    curl -fsSL -o "$tool" https://github.com/AppImage/appimagetool/releases/download/1.9.1/appimagetool-x86_64.AppImage
    chmod +x "$tool"
  fi
  # The tool is an AppImage itself; a CI runner has no FUSE to mount it with.
  APPIMAGE_EXTRACT_AND_RUN=1 ARCH=x86_64 "$tool" --no-appstream "$appdir" "$OUT/gitnoob_${VERSION}_amd64.AppImage"

  # .deb, under the same package name as the Tauri one so it upgrades in place.
  deb=$(mktemp -d)/gitnoob
  mkdir -p "$deb/DEBIAN" "$deb/usr/bin" "$deb/usr/share/applications" "$deb/usr/share/icons/hicolor/128x128/apps" "$deb/usr/share/icons/hicolor/32x32/apps"
  cp "$bin" "$deb/usr/bin/gitnoob"
  cp "$ICONS/128x128.png" "$deb/usr/share/icons/hicolor/128x128/apps/gitnoob.png"
  cp "$ICONS/32x32.png" "$deb/usr/share/icons/hicolor/32x32/apps/gitnoob.png"
  desktop_entry /usr/bin/gitnoob > "$deb/usr/share/applications/gitnoob.desktop"
  cat > "$deb/DEBIAN/control" <<CONTROL
Package: gitnoob
Version: $VERSION
Architecture: amd64
Maintainer: gitnoob <gitnoob@users.noreply.github.com>
Homepage: https://github.com/AVMG20/gitnoob
Section: devel
Priority: optional
Depends: git, libc6, libxkbcommon0, libxkbcommon-x11-0, libwayland-client0, libx11-xcb1, libxcb1, libfontconfig1, libfreetype6, libdbus-1-3, libvulkan1
Description: An open-source Git client
CONTROL
  dpkg-deb --build --root-owner-group "$deb" "$OUT/gitnoob_${VERSION}_amd64.deb" >/dev/null
  ;;

MINGW* | MSYS* | CYGWIN*)
  cargo build --release
  nsis=$(command -v makensis || echo "/c/Program Files (x86)/NSIS/makensis.exe")
  # makensis resolves relative paths from the script's folder: hand it absolute ones.
  "$nsis" -V2 -DVERSION="$VERSION" \
    -DBIN="$(cygpath -w "$(cd "$TARGET/release" && pwd)/gitnoob.exe")" \
    -DICON="$(cygpath -w "$PWD/$ICONS/icon.ico")" \
    -DOUT="$(cygpath -w "$OUT/gitnoob_${VERSION}_x64-setup.exe")" \
    scripts/windows/installer.nsi
  ;;

*)
  echo "No packaging for $(uname -s)" >&2
  exit 1
  ;;
esac

ls -l "$OUT"
