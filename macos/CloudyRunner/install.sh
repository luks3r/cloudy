#!/usr/bin/env bash
# Build CloudyRunner.app and copy it to ~/Applications (ADR-0008).
# Signs with the first "Apple Development" identity; falls back to ad-hoc
# (works, but every rebuild then needs a fresh TCC grant).
set -euo pipefail
cd "$(dirname "$0")"

dest="${CLOUDY_RUNNER_DEST:-$HOME/Applications}"
build="$(mktemp -d)"
trap 'rm -rf "$build"' EXIT

identity=$(security find-identity -v -p codesigning | awk -F'"' '/"Apple Development:/ {print $2; exit}')
if [[ -n "$identity" ]]; then
  team=$(security find-certificate -c "$identity" -p | openssl x509 -noout -subject -nameopt multiline | awk -F' = ' '/organizationalUnitName/ {print $2; exit}')
  sign=(CODE_SIGN_IDENTITY="$identity" DEVELOPMENT_TEAM="$team")
else
  echo "warning: no Apple Development identity; signing ad-hoc" >&2
  sign=(CODE_SIGN_IDENTITY=- DEVELOPMENT_TEAM=)
fi

xcodebuild -quiet -project CloudyRunner.xcodeproj -target CloudyRunner -configuration Release \
  SYMROOT="$build/sym" OBJROOT="$build/obj" "${sign[@]}" build

app="$build/sym/Release/CloudyRunner.app"
codesign --verify --strict "$app"
mkdir -p "$dest"
rm -rf "$dest/CloudyRunner.app"
ditto "$app" "$dest/CloudyRunner.app"
codesign -dr- "$dest/CloudyRunner.app" 2>&1 | sed -n 's/^\(# \)\{0,1\}designated => /designated requirement: /p'
echo "installed $dest/CloudyRunner.app"
