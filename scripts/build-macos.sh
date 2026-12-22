#!/bin/bash
set -euo pipefail
cd "$(dirname "$0")/.."

configuration=${1:-release}
case "$configuration" in
  debug) profile=dev ;;
  release) profile=release ;;
  *) echo "usage: $0 [debug|release]" >&2; exit 2 ;;
esac

cargo_target_dir=${CARGO_TARGET_DIR:-backend/target}
# shellcheck source=scripts/transcribe-cache.sh
source scripts/transcribe-cache.sh
handy_configure_build_env "$cargo_target_dir"

swift_build=(swift build --package-path macos-ui -c "$configuration" --product HandyUI)
if [[ $configuration == release ]]; then
  swift_build+=(-Xswiftc -g)
fi
if [[ -n ${HANDY_SWIFT_SCRATCH_PATH:-} ]]; then
  swift_build+=(--scratch-path "$HANDY_SWIFT_SCRATCH_PATH")
fi

out="backend/target/$configuration"
mkdir -p "$out"
stage=$(mktemp -d "$out/handy.XXXXXX")
swift_pid=""
cleanup() {
  if [[ -n $swift_pid ]]; then
    kill "$swift_pid" 2>/dev/null || true
    wait "$swift_pid" 2>/dev/null || true
  fi
  rm -rf "$stage"
}
trap cleanup EXIT

swift_log="$stage/swift-build.log"
"${swift_build[@]}" >"$swift_log" 2>&1 &
swift_pid=$!

build_start="$stage/cargo-start"
touch "$build_start"

cargo_status=0
cargo build --locked --manifest-path backend/Cargo.toml --target-dir "$cargo_target_dir" \
  --profile "$profile" --bin handy-engine || cargo_status=$?

if (( cargo_status != 0 )); then
  kill "$swift_pid" 2>/dev/null || true
  wait "$swift_pid" 2>/dev/null || true
  swift_pid=""
  cat "$swift_log"
  exit "$cargo_status"
fi

app="$stage/Handy.app"
contents="$app/Contents"
mkdir -p "$contents/MacOS" "$contents/Resources"
install -m 755 "$cargo_target_dir/$configuration/handy-engine" "$contents/MacOS/"
handy_transcribe_cache_save "$cargo_target_dir/$configuration" "$build_start"

swift_status=0
wait "$swift_pid" || swift_status=$?
swift_pid=""
cat "$swift_log"
if (( swift_status != 0 )); then
  exit "$swift_status"
fi

ui_dir=$("${swift_build[@]}" --show-bin-path)
install -m 755 "$ui_dir/HandyUI" "$contents/MacOS/"
if [[ $configuration == release ]]; then
  xcrun dsymutil "$ui_dir/HandyUI" -o "$stage/HandyUI.dSYM"
  xcrun strip -S -x "$contents/MacOS/HandyUI"
fi
install -m 644 backend/icons/icon.icns "$contents/Resources/"
ditto backend/resources "$contents/Resources/resources"
test -s "$contents/Resources/resources/models/silero-vad-v6.2-F32.gguf"

version=$(awk -F '"' '/^version *=/ {print $2; exit}' backend/Cargo.toml)
[[ $version =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]] || { echo "Invalid app version: $version" >&2; exit 1; }
cp backend/Info.plist "$contents/Info.plist"
plutil -insert CFBundleShortVersionString -string "$version" "$contents/Info.plist"
plutil -insert CFBundleVersion -string "$version" "$contents/Info.plist"

identity=${HANDY_SIGN_IDENTITY:-}
if [[ -z $identity ]]; then
  identities=$(security find-identity -v -p codesigning 2>/dev/null || true)
  identity=$(awk -F '"' '$2 ~ /^Apple Development:/ { print $2; exit }' <<< "$identities")
  if [[ -z $identity && $identities == *'"Handy Local Dev"'* ]]; then
    identity='Handy Local Dev'
  fi
  if [[ -z $identity ]]; then
    identity='-'
  fi
fi
timestamp=--timestamp=none
if [[ $identity == 'Developer ID Application:'* ]]; then
  timestamp=--timestamp
fi
sign=(codesign --force --options runtime "$timestamp" --sign "$identity" --entitlements backend/Entitlements.plist)
"${sign[@]}" "$contents/MacOS/handy-engine"
"${sign[@]}" "$app"
codesign --verify --deep --strict "$app"
if [[ $configuration == release ]]; then
  rm -rf "$out/HandyUI.dSYM"
  mv "$stage/HandyUI.dSYM" "$out/"
fi
rm -rf "$out/Handy.app"
mv "$app" "$out/Handy.app"
echo "Built $out/Handy.app (signed with: $identity)"
