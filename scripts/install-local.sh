#!/usr/bin/env bash
# Build, sign with a persistent local macOS certificate (preserving hardened
# runtime + entitlements so Microphone & Accessibility TCC persist across
# rebuilds), atomically install into /Applications/Handy.app, and launch.
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
APP_SRC="$ROOT_DIR/src-tauri/target/release/bundle/macos/Handy.app"
APP_DST="/Applications/Handy.app"
APP_STAGE="/Applications/Handy.app.new"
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
  ENT_TMP="$(mktemp /tmp/handy-entitlements.XXXXXX.plist)"
  trap 'rm -f "$ENT_TMP"; rm -rf "$APP_STAGE"' EXIT
  if codesign -d --entitlements - --xml "$APP_SRC" > "$ENT_TMP" 2>/dev/null && [ -s "$ENT_TMP" ]; then
    codesign --force --deep --options runtime --entitlements "$ENT_TMP" --sign "$IDENTITY" --timestamp=none "$APP_SRC"
  else
    codesign --force --deep --options runtime --sign "$IDENTITY" --timestamp=none "$APP_SRC"
  fi
else
  trap 'rm -rf "$APP_STAGE"' EXIT
  echo "==> Certificate '$IDENTITY' not found in Keychain; keeping ad-hoc signature."
fi

echo "==> Staging $APP_SRC -> $APP_STAGE"
rm -rf "$APP_STAGE"
cp -R "$APP_SRC" "$APP_STAGE"

echo "==> Stopping running Handy..."
osascript -e 'quit app "Handy"' 2>/dev/null || true
sleep 1
pkill -f "Handy.app/Contents/MacOS/handy" 2>/dev/null || true
sleep 0.5

if [ -d "$APP_DST" ] && [ ! -d "$APP_ORIG" ]; then
  echo "==> Backing up original Handy.app -> $APP_ORIG"
  mv "$APP_DST" "$APP_ORIG"
elif [ -d "$APP_DST" ]; then
  rm -rf "$APP_DST"
fi

echo "==> Promoting $APP_STAGE -> $APP_DST"
mv "$APP_STAGE" "$APP_DST"

echo "==> Launching /Applications/Handy.app..."
open "$APP_DST"
echo "==> Done!"
