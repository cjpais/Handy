#!/usr/bin/env bash
# Build, sign with a persistent local macOS certificate (so Accessibility TCC
# never resets across rebuilds), install into /Applications/Handy.app, and launch.
#
# Usage:
#   bun run install:local
#   HANDY_SIGN_IDENTITY="Handy Local Dev" bun run install:local
#
# First-time certificate setup (optional, one-time):
#   Keychain Access -> Certificate Assistant -> Create a Certificate...
#   Name: "Handy Local Dev", Identity Type: Self Signed Root,
#   Certificate Type: Code Signing.
# If no matching certificate exists in Keychain, falls back to ad-hoc ("-").
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
APP_SRC="$ROOT_DIR/src-tauri/target/release/bundle/macos/Handy.app"
APP_DST="/Applications/Handy.app"
APP_ORIG="/Applications/Handy.orig.app"
IDENTITY="${HANDY_SIGN_IDENTITY:-}"

if [ -z "$IDENTITY" ]; then
  IDENTITY="$(security find-identity -v -p codesigning 2>/dev/null | sed -n 's/.*"\(Apple Development:[^"]*\)".*/\1/p' | head -n 1 || true)"
fi
if [ -z "$IDENTITY" ]; then
  IDENTITY="Handy Local Dev"
fi

cd "$ROOT_DIR"

echo "==> Building release Handy.app..."
CMAKE_POLICY_VERSION_MINIMUM=3.5 bun run tauri build --bundles app --config '{"bundle":{"createUpdaterArtifacts":false}}'

if security find-identity -v -p codesigning 2>/dev/null | grep -Fq "\"$IDENTITY\""; then
  echo "==> Signing Handy.app with persistent certificate: $IDENTITY"
  codesign --force --deep --sign "$IDENTITY" --timestamp=none "$APP_SRC"
else
  echo "==> Certificate '$IDENTITY' not found in Keychain; keeping ad-hoc signature."
  echo "    Tip: create a self-signed Code Signing cert named '$IDENTITY' in Keychain Access"
  echo "    so macOS Accessibility permissions persist across rebuilds."
fi

echo "==> Stopping running Handy..."
osascript -e 'quit app "Handy"' 2>/dev/null || true
sleep 1
pkill -f "Handy.app/Contents/MacOS/handy" 2>/dev/null || true
sleep 0.5

if [ -d "$APP_DST" ] && [ ! -d "$APP_ORIG" ]; then
  echo "==> Backing up original Handy.app -> $APP_ORIG"
  mv "$APP_DST" "$APP_ORIG"
else
  rm -rf "$APP_DST"
fi

echo "==> Installing $APP_SRC -> $APP_DST"
cp -R "$APP_SRC" "$APP_DST"

echo "==> Launching /Applications/Handy.app..."
open "$APP_DST"
echo "==> Done!"
