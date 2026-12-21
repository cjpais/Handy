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
DISCOVERY_FILE="$HOME/Library/Application Support/com.pais.handy/control_api.json"
IDENTITY="${HANDY_SIGN_IDENTITY:-}"
ALLOW_ADHOC="${HANDY_ALLOW_ADHOC:-0}"
ENT_TMP=""

cleanup() {
  if [ -n "$ENT_TMP" ]; then
    rm -f "$ENT_TMP"
  fi
  rm -rf "$APP_STAGE"
}
trap cleanup EXIT

if [ -z "$IDENTITY" ]; then
  IDENTITY="$(security find-identity -v -p codesigning 2>/dev/null | sed -n 's/.*"\(Apple Development:[^"]*\)".*/\1/p' | head -n 1 || true)"
fi
if [ -z "$IDENTITY" ]; then
  IDENTITY="Handy Local Dev"
fi

SIGN_WITH_IDENTITY=0
if security find-identity -v -p codesigning 2>/dev/null | grep -Fq "\"$IDENTITY\""; then
  SIGN_WITH_IDENTITY=1
fi
if [ "$SIGN_WITH_IDENTITY" -ne 1 ] && [ "$ALLOW_ADHOC" != "1" ]; then
  echo "error: signing certificate '$IDENTITY' was not found in your Keychain." >&2
  echo "       Install the persistent local certificate (or set HANDY_SIGN_IDENTITY to an installed identity)." >&2
  echo "       Refusing to silently fall back to ad-hoc signing; rerun with HANDY_ALLOW_ADHOC=1 to allow it" >&2
  echo "       (macOS permissions will have to be granted again after an ad-hoc build)." >&2
  exit 1
fi

cd "$ROOT_DIR"

echo "==> Building release Handy.app..."
CMAKE_POLICY_VERSION_MINIMUM=3.5 bun run tauri build --bundles app --config '{"bundle":{"createUpdaterArtifacts":false}}'

echo "==> Building HandyUI helper..."
swift build -c release --package-path "$ROOT_DIR/macos-ui"
HANDY_UI_BIN="$ROOT_DIR/macos-ui/.build/release/HandyUI"
if [ ! -f "$HANDY_UI_BIN" ]; then
  echo "error: HandyUI helper was not produced at $HANDY_UI_BIN" >&2
  exit 1
fi
mkdir -p "$APP_SRC/Contents/Helpers"
cp "$HANDY_UI_BIN" "$APP_SRC/Contents/Helpers/HandyUI"
chmod +x "$APP_SRC/Contents/Helpers/HandyUI"

is_macho() {
  [ -f "$1" ] && [ ! -L "$1" ] && file -b "$1" 2>/dev/null | grep -Eq '^Mach-O'
}

extract_entitlements() {
  local target="$1"
  local dest="$2"
  codesign -d --entitlements - --xml "$target" > "$dest" 2>/dev/null && [ -s "$dest" ]
}

sign_code() {
  local target="$1"
  local ent_file=""
  echo "    signing ${target#"$APP_SRC"/}"
  ent_file="$(mktemp /tmp/handy-nested-entitlements.XXXXXX.plist)"
  if extract_entitlements "$target" "$ent_file"; then
    codesign --force --options runtime --entitlements "$ent_file" --timestamp=none --sign "$IDENTITY" "$target"
  else
    codesign --force --options runtime --timestamp=none --sign "$IDENTITY" "$target"
  fi
  rm -f "$ent_file"
}

# Sign a nested bundle (helper .app, .framework, .xpc, ...) inside-out: its own
# contents first, then the bundle itself.
sign_nested_bundle() {
  local bundle="$1"
  local child
  while IFS= read -r -d '' child; do
    sign_nested_item "$child"
  done < <(find "$bundle" -mindepth 1 -maxdepth 1 -print0)
  sign_code "$bundle"
}

# Recursively sign nested code deepest-first: bundles, Mach-O binaries and
# dylibs get signed; non-code resources and symlinks are skipped.
sign_nested_item() {
  local path="$1"
  if [ -L "$path" ]; then
    return 0
  fi
  if [ -d "$path" ]; then
    case "$(basename "$path")" in
      *.app|*.framework|*.xpc|*.appex)
        sign_nested_bundle "$path"
        ;;
      *)
        local child
        while IFS= read -r -d '' child; do
          sign_nested_item "$child"
        done < <(find "$path" -mindepth 1 -maxdepth 1 -print0)
        ;;
    esac
  elif [ -f "$path" ] && is_macho "$path"; then
    # The outer bundle signing below seals the main executable with the app's
    # entitlements; nested binaries are signed individually here.
    if [ "$path" = "$APP_SRC/Contents/MacOS/$MAIN_BINARY" ]; then
      return 0
    fi
    sign_code "$path"
  fi
}

if [ "$SIGN_WITH_IDENTITY" -eq 1 ]; then
  echo "==> Signing Handy.app inside-out with persistent certificate: $IDENTITY"
  MAIN_BINARY="$(/usr/libexec/PlistBuddy -c 'Print :CFBundleExecutable' "$APP_SRC/Contents/Info.plist" 2>/dev/null || basename "${APP_SRC%.app}")"
  ENT_TMP="$(mktemp /tmp/handy-entitlements.XXXXXX.plist)"
  if ! extract_entitlements "$APP_SRC" "$ENT_TMP"; then
    echo "error: failed to extract entitlements from $APP_SRC" >&2
    echo "       Refusing to re-sign Handy.app without its existing entitlements." >&2
    exit 1
  fi

  # Sign nested helpers/frameworks/binaries/dylibs inside-out before sealing
  # the outer bundle. No --deep: every nested code item is signed explicitly
  # so hardened runtime and TCC survive rebuilds.
  while IFS= read -r -d '' child; do
    sign_nested_item "$child"
  done < <(find "$APP_SRC/Contents" -mindepth 1 -maxdepth 1 -print0)

  echo "    signing Handy.app (with entitlements)"
  codesign --force --options runtime --entitlements "$ENT_TMP" --sign "$IDENTITY" --timestamp=none "$APP_SRC"
else
  echo "==> HANDY_ALLOW_ADHOC=1: certificate '$IDENTITY' not found; keeping ad-hoc signature."
  echo "    re-sealing ad-hoc signatures after copying HandyUI"
  codesign --force --sign - "$APP_SRC/Contents/Helpers/HandyUI"
  codesign --force --sign - "$APP_SRC"
fi

echo "==> Staging $APP_SRC -> $APP_STAGE"
rm -rf "$APP_STAGE"
cp -R "$APP_SRC" "$APP_STAGE"

# PID recorded in the Control API discovery file, if the file is present and
# contains a numeric pid.
discovery_pid() {
  local file="$DISCOVERY_FILE"
  [ -f "$file" ] || return 0
  if command -v python3 >/dev/null 2>&1; then
    python3 - "$file" <<'PY' 2>/dev/null || true
import json, sys
try:
    with open(sys.argv[1], "r", encoding="utf-8") as f:
        pid = json.load(f).get("pid")
    if isinstance(pid, int) and pid > 0:
        print(pid)
except Exception:
    pass
PY
  else
    sed -n 's/.*"pid"[[:space:]]*:[[:space:]]*\([0-9][0-9]*\).*/\1/p' "$file" 2>/dev/null | head -n 1 || true
  fi
}

HANDY_EXECUTABLE="/Applications/Handy.app/Contents/MacOS/handy"
HANDY_UI_EXECUTABLE="/Applications/Handy.app/Contents/Helpers/HandyUI"

# True when PID is the installed Handy desktop executable and NOT an `mcp-stdio` bridge.
# Match argv[0] exactly so shells/debuggers that merely mention the path are never killed.
is_handy_process() {
  local pid="$1" args exe
  [ -n "$pid" ] || return 1
  args="$(ps -p "$pid" -o args= 2>/dev/null | sed 's/^[[:space:]]*//; s/[[:space:]]*$//')" || return 1
  [ -n "$args" ] || return 1
  case "$args" in
    *mcp-stdio*) return 1 ;;
  esac
  exe="${args%% *}"
  [ "$exe" = "$HANDY_EXECUTABLE" ]
}

# True when PID is the bundled HandyUI helper. Match argv[0] exactly.
is_handy_ui_process() {
  local pid="$1" args exe
  [ -n "$pid" ] || return 1
  args="$(ps -p "$pid" -o args= 2>/dev/null | sed 's/^[[:space:]]*//; s/[[:space:]]*$//')" || return 1
  [ -n "$args" ] || return 1
  exe="${args%% *}"
  [ "$exe" = "$HANDY_UI_EXECUTABLE" ]
}

# PIDs of the bundled Handy desktop binary, excluding `mcp-stdio` bridges.
handy_main_pids() {
  ps -axo pid=,args= | while read -r pid args; do
    [ -n "$pid" ] || continue
    case "$args" in
      *mcp-stdio*) continue ;;
    esac
    exe="${args%% *}"
    if [ "$exe" = "$HANDY_EXECUTABLE" ]; then
      echo "$pid"
    fi
  done
}

# PIDs of an orphaned or still-attached HandyUI helper.
handy_ui_pids() {
  ps -axo pid=,args= | while read -r pid args; do
    [ -n "$pid" ] || continue
    exe="${args%% *}"
    if [ "$exe" = "$HANDY_UI_EXECUTABLE" ]; then
      echo "$pid"
    fi
  done
}

stop_handy() {
  echo "==> Stopping running Handy..."
  osascript -e 'quit app "Handy"' 2>/dev/null || true
  sleep 1

  local -a candidates=()
  local -a helper_candidates=()
  local pid disc_pid
  disc_pid="$(discovery_pid)"
  if [ -n "$disc_pid" ] && is_handy_process "$disc_pid"; then
    candidates+=("$disc_pid")
  fi
  while IFS= read -r pid; do
    if [ -n "$pid" ]; then
      candidates+=("$pid")
    fi
  done < <(handy_main_pids || true)
  while IFS= read -r pid; do
    if [ -n "$pid" ]; then
      helper_candidates+=("$pid")
    fi
  done < <(handy_ui_pids || true)

  if [ "${#candidates[@]}" -gt 0 ]; then
    local unique p
    unique="$(printf '%s\n' "${candidates[@]}" | sort -u | tr '\n' ' ')"
    for p in $unique; do
      [ "$p" = "$$" ] && continue
      if is_handy_process "$p"; then
        echo "    stopping Handy process $p"
        kill "$p" 2>/dev/null || true
      fi
    done
    sleep 0.5
    for p in $unique; do
      if kill -0 "$p" 2>/dev/null && is_handy_process "$p"; then
        echo "    force-stopping Handy process $p"
        kill -9 "$p" 2>/dev/null || true
      fi
    done
  fi

  # Stop HandyUI even when Handy already exited, so an orphaned helper cannot
  # reconnect and render a duplicate HUD after the new bundle is installed.
  if [ "${#helper_candidates[@]}" -gt 0 ]; then
    local unique p
    unique="$(printf '%s\n' "${helper_candidates[@]}" | sort -u | tr '\n' ' ')"
    for p in $unique; do
      [ "$p" = "$$" ] && continue
      if is_handy_ui_process "$p"; then
        echo "    stopping HandyUI process $p"
        kill "$p" 2>/dev/null || true
      fi
    done
    sleep 0.5
    for p in $unique; do
      if kill -0 "$p" 2>/dev/null && is_handy_ui_process "$p"; then
        echo "    force-stopping HandyUI process $p"
        kill -9 "$p" 2>/dev/null || true
      fi
    done
  fi
}

stop_handy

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
