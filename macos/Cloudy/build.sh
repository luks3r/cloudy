#!/bin/sh
# Build Cloudy.app (host + File Provider extension) without an Xcode project
# (ADR-0018). Signs with the first "Apple Development" identity (free Apple
# ID); SIGN=<identity> to pick another. `./build.sh install` also copies it
# to ~/Applications, registers the extension and adds the domain.
set -eu
cd "$(dirname "$0")"
SIGN=${SIGN:-$(security find-identity -v -p codesigning | awk -F'"' '/Apple Development/{print $2; exit}')}
[ -n "$SIGN" ] || { echo "no Apple Development identity: see docs/macos-files.md" >&2; exit 1; }
APP=build/Cloudy.app
EXT=$APP/Contents/PlugIns/CloudyFiles.appex
rm -rf build && mkdir -p "$APP/Contents/MacOS" "$EXT/Contents/MacOS"
# Each build a new version: the system reloads a replaced extension.
VERSION=$(date +%s)
TARGET="-target $(uname -m)-apple-macos14"

xcrun swiftc $TARGET -O -parse-as-library -application-extension -module-name CloudyFiles \
  -Xlinker -e -Xlinker _NSExtensionMain Files/*.swift -o "$EXT/Contents/MacOS/CloudyFiles"
xcrun swiftc $TARGET -O Host/*.swift -o "$APP/Contents/MacOS/Cloudy"

plist() { # file, then key type value triples for plutil -insert
  f=$1; shift; plutil -create xml1 "$f"
  while [ $# -gt 0 ]; do plutil -insert "$1" "$2" "$3" "$f"; shift 3; done
}
plist "$EXT/Contents/Info.plist" \
  CFBundleIdentifier -string dev.cloudy.app.files CFBundleExecutable -string CloudyFiles \
  CFBundleName -string CloudyFiles CFBundlePackageType -string XPC! \
  CFBundleShortVersionString -string 0.1 CFBundleVersion -string "$VERSION" LSMinimumSystemVersion -string 14.0
plutil -insert NSExtension -dictionary "$EXT/Contents/Info.plist"
plutil -insert NSExtension.NSExtensionPointIdentifier -string com.apple.fileprovider-nonui "$EXT/Contents/Info.plist"
plutil -insert NSExtension.NSExtensionPrincipalClass -string CloudyFiles.Extension "$EXT/Contents/Info.plist"
plutil -insert NSExtension.NSExtensionFileProviderSupportsEnumeration -bool true "$EXT/Contents/Info.plist"
plist "$APP/Contents/Info.plist" \
  CFBundleIdentifier -string dev.cloudy.app CFBundleExecutable -string Cloudy \
  CFBundleName -string Cloudy CFBundlePackageType -string APPL \
  CFBundleShortVersionString -string 0.1 CFBundleVersion -string "$VERSION" LSMinimumSystemVersion -string 14.0 \
  LSUIElement -bool true
# Finder → Services → Bring Back from Cloudy, for links only (ADR-0024).
plutil -insert NSServices -json '[{"NSMenuItem":{"default":"Bring Back from Cloudy"},"NSMessage":"bringBack","NSPortName":"Cloudy","NSRequiredContext":{},"NSSendFileTypes":["public.symlink"]}]' "$APP/Contents/Info.plist"

codesign --force --options runtime --entitlements files.entitlements -s "$SIGN" "$EXT"
codesign --force --options runtime -s "$SIGN" "$APP"

if [ "${1:-}" = install ]; then
  DEST=$HOME/Applications/Cloudy.app
  mkdir -p "$HOME/Applications" && rm -rf "$DEST" && cp -R "$APP" "$DEST"
  # Replacing the bundle drops the registration (ADR-0018), and
  # fileproviderd keeps the old extension until it restarts (launchd
  # relaunches it; other File Provider apps reconnect within seconds).
  for _ in 1 2 3 4 5; do
    pluginkit -a "$DEST/Contents/PlugIns/CloudyFiles.appex"; sleep 2
    pluginkit -m -i dev.cloudy.app.files | grep -q . && break
  done
  killall fileproviderd 2>/dev/null || true
  for _ in $(seq 15); do
    sleep 4
    "$DEST/Contents/MacOS/Cloudy" add 2>/dev/null && exit 0
  done
  echo "domain not added: run $DEST/Contents/MacOS/Cloudy add" >&2
  exit 1
fi
