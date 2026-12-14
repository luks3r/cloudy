#!/bin/sh
# Spike build without an Xcode project. SIGN=- for ad-hoc, else a codesign
# identity (default: the first "Apple Development" one). Output: build/CloudySpike.app
set -eu
cd "$(dirname "$0")"
SIGN=${SIGN:-$(security find-identity -v -p codesigning | awk -F'"' '/Apple Development/{print $2; exit}')}
SIGN=${SIGN:--}
APP=build/CloudySpike.app
EXT=$APP/Contents/PlugIns/CloudySpikeExt.appex
rm -rf build && mkdir -p "$APP/Contents/MacOS" "$EXT/Contents/MacOS"
TARGET="-target arm64-apple-macos14"

xcrun swiftc $TARGET -O -parse-as-library -application-extension -module-name CloudySpikeExt \
  -Xlinker -e -Xlinker _NSExtensionMain Ext/*.swift -o "$EXT/Contents/MacOS/CloudySpikeExt"
xcrun swiftc $TARGET -O Host/main.swift -o "$APP/Contents/MacOS/CloudySpike"
# Stand-in for the Nix-built cloudy: outside the app, ad-hoc signed.
xcrun swiftc $TARGET -O Server/main.swift -o build/cloudy-spike-server
codesign --force -s - build/cloudy-spike-server

plist() { # file key-value pairs as plutil -insert args
  f=$1; shift; plutil -create xml1 "$f"
  while [ $# -gt 0 ]; do plutil -insert "$1" "$2" "$3" "$f"; shift 3; done
}
plist "$EXT/Contents/Info.plist" \
  CFBundleIdentifier -string dev.cloudy.spike.ext CFBundleExecutable -string CloudySpikeExt \
  CFBundleName -string CloudySpikeExt CFBundlePackageType -string XPC! \
  CFBundleShortVersionString -string 0.1 CFBundleVersion -string 1 LSMinimumSystemVersion -string 14.0
plutil -insert NSExtension -dictionary "$EXT/Contents/Info.plist"
plutil -insert NSExtension.NSExtensionPointIdentifier -string com.apple.fileprovider-nonui "$EXT/Contents/Info.plist"
plutil -insert NSExtension.NSExtensionPrincipalClass -string CloudySpikeExt.Extension "$EXT/Contents/Info.plist"
plutil -insert NSExtension.NSExtensionFileProviderSupportsEnumeration -bool true "$EXT/Contents/Info.plist"
plist "$APP/Contents/Info.plist" \
  CFBundleIdentifier -string dev.cloudy.spike CFBundleExecutable -string CloudySpike \
  CFBundleName -string CloudySpike CFBundlePackageType -string APPL \
  CFBundleShortVersionString -string 0.1 CFBundleVersion -string 1 LSMinimumSystemVersion -string 14.0 \
  LSUIElement -bool true

codesign --force --options runtime --entitlements ext.entitlements -s "$SIGN" "$EXT"
codesign --force --options runtime -s "$SIGN" "$APP"
codesign -dvv "$APP" 2>&1 | grep -E "^(Authority|Signature|TeamIdentifier)" || true
