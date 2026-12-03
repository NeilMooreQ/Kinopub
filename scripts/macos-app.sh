#!/bin/sh
# Kinopub.app for macOS: the release build, its icon, libmpv with every
# library it needs (from Homebrew: brew install mpv dylibbundler) inside the
# bundle, an ad-hoc signature.
# Usage: scripts/macos-app.sh [--install] [--zip]
#   --install: into /Applications;  --zip: target/release/Kinopub-macOS-<arch>.zip
set -eu
cd "$(dirname "$0")/.."
VERSION=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
cargo build --release -p kinopub

APP=target/release/Kinopub.app
rm -rf "$APP"
mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources"
cp target/release/kinopub "$APP/Contents/MacOS/kinopub"

# The icon: every size iconutil wants, from the one PNG.
SET=target/release/kinopub.iconset
rm -rf "$SET" && mkdir -p "$SET"
for s in 16 32 128 256 512; do
  sips -z $s $s crates/app/icon/icon.png --out "$SET/icon_${s}x${s}.png" >/dev/null
  d=$((s * 2))
  sips -z $d $d crates/app/icon/icon.png --out "$SET/icon_${s}x${s}@2x.png" >/dev/null
done
iconutil -c icns "$SET" -o "$APP/Contents/Resources/kinopub.icns"

# libmpv and what it links, beside each other in Frameworks (the app looks
# there first: crates/app/src/mpv.rs).
MPV=$(brew --prefix mpv)/lib/libmpv.2.dylib
FW="$APP/Contents/Frameworks"
mkdir -p "$FW"
cp "$(realpath "$MPV")" "$FW/libmpv.2.dylib"
chmod u+w "$FW/libmpv.2.dylib"
install_name_tool -id @loader_path/libmpv.2.dylib "$FW/libmpv.2.dylib"
dylibbundler -of -b -cd -x "$FW/libmpv.2.dylib" -d "$FW" -p @loader_path/ >/dev/null
# dylibbundler can leave a library with the same rpath twice, which dyld
# refuses: each one kept once.
for lib in "$FW"/*.dylib; do
  otool -l "$lib" | awk '/cmd LC_RPATH/{getline; getline; print $2}' | sort | uniq -d | while read -r rp; do
    while [ "$(otool -l "$lib" | awk '/cmd LC_RPATH/{getline; getline; print $2}' | grep -cx "$rp")" -gt 1 ]; do
      install_name_tool -delete_rpath "$rp" "$lib"
    done
  done
done

cat > "$APP/Contents/Info.plist" <<EOF
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleName</key><string>Kinopub</string>
  <key>CFBundleDevelopmentRegion</key><string>ru</string>
  <key>CFBundleLocalizations</key><array><string>ru</string></array>
  <key>CFBundleDisplayName</key><string>Kinopub</string>
  <key>CFBundleIdentifier</key><string>pub.kino.kinopub</string>
  <key>CFBundleVersion</key><string>$VERSION</string>
  <key>CFBundleShortVersionString</key><string>$VERSION</string>
  <key>CFBundleExecutable</key><string>kinopub</string>
  <key>CFBundleIconFile</key><string>kinopub</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>LSMinimumSystemVersion</key><string>12.0</string>
  <key>LSApplicationCategoryType</key><string>public.app-category.entertainment</string>
  <key>NSHighResolutionCapable</key><true/>
  <key>NSSupportsAutomaticGraphicsSwitching</key><true/>
</dict>
</plist>
EOF

# Every library signed anew (their paths changed), then the app.
find "$FW" -name '*.dylib' -exec codesign --force --sign - {} \;
codesign --force --sign - "$APP"
echo "$APP"

for arg in "$@"; do
  case "$arg" in
    --install)
      rm -rf /Applications/Kinopub.app
      cp -R "$APP" /Applications/
      echo "/Applications/Kinopub.app" ;;
    --zip)
      ZIP="target/release/Kinopub-macOS-$(uname -m).zip"
      rm -f "$ZIP"
      ditto -c -k --keepParent "$APP" "$ZIP"
      echo "$ZIP" ;;
  esac
done
