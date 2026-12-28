#!/bin/bash
set -euo pipefail
cd "$(dirname "$0")/.."

configuration=${1:-release}
case "$configuration" in
  debug) profile=dev ;;
  release) profile=release ;;
  *) echo "usage: $0 [debug|release]" >&2; exit 2 ;;
esac

if [[ ${HANDY_ENABLE_UPDATES:-0} == 1 ]]; then
  [[ ${HANDY_SPARKLE_PUBLIC_KEY:-} =~ ^[A-Za-z0-9+/]{43}=$ ]] || {
    echo "Set HANDY_SPARKLE_PUBLIC_KEY to the Sparkle public EdDSA key" >&2
    exit 1
  }
  [[ $(uname -m) == arm64 && ${HANDY_SIGN_IDENTITY:-} == 'Developer ID Application:'* ]] || {
    echo "Update builds require Apple Silicon and a Developer ID Application identity" >&2
    exit 1
  }
fi

cargo_target_dir=${CARGO_TARGET_DIR:-backend/target}
# shellcheck source=scripts/transcribe-cache.sh
source scripts/transcribe-cache.sh
handy_configure_build_env "$cargo_target_dir"

swift_build=(swift build --package-path macos-ui -c "$configuration" --product HandyUI)
if [[ ${HANDY_ENABLE_UPDATES:-0} == 1 ]]; then
  swift_build+=(-Xlinker -rpath -Xlinker @executable_path/../Frameworks)
fi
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

# Package App Intents metadata before signing so the signature covers it.
appintents_proc=$(xcrun --find appintentsmetadataprocessor 2>/dev/null || true)
if [[ -n $appintents_proc ]]; then
  case "$configuration" in
    debug) swift_cfg=Debug ;;
    release) swift_cfg=Release ;;
  esac
  const_list="$stage/appintents-const-vals.list"
  : > "$const_list"
  metadata_root="macos-ui/.build/out/Intermediates.noindex/HandyUI.build/$swift_cfg/HandyUI-p.build/Objects-normal"
  if [[ -d $metadata_root ]]; then
    find "$metadata_root" -mindepth 2 -maxdepth 2 -name '*.swiftconstvalues' -print >> "$const_list"
  fi
  if [[ -s $const_list ]]; then
    src_list="$stage/appintents-sources.list"
    find macos-ui/Sources/HandyUI -name '*.swift' -print | sort > "$src_list"
    "$appintents_proc" \
      --output "$contents/Resources" \
      --toolchain-dir "$(dirname "$(dirname "$(dirname "$appintents_proc")")")" \
      --module-name HandyUI \
      --sdk-root "$(xcrun --show-sdk-path)" \
      --xcode-version "$(xcodebuild -version | awk 'NR==1 {print $2}')" \
      --platform-family macOS \
      --deployment-target 15.0 \
      --target-triple "$(uname -m)-apple-macos15.0" \
      --source-file-list "$src_list" \
      --swift-const-vals-list "$const_list" \
      --no-app-shortcuts-localization \
      --force
  fi
fi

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
sign=(codesign --force --options runtime "$timestamp" --sign "$identity")
if [[ ${HANDY_ENABLE_UPDATES:-0} == 1 ]]; then
  plist="$contents/Info.plist"
  plutil -insert SUFeedURL -string "https://github.com/dadg-tech/Handy/releases/latest/download/appcast.xml" "$plist"
  plutil -insert SUPublicEDKey -string "$HANDY_SPARKLE_PUBLIC_KEY" "$plist"
  plutil -insert SUEnableAutomaticChecks -bool YES "$plist"
  plutil -insert SUAllowsAutomaticUpdates -bool NO "$plist"
  plutil -insert SUVerifyUpdateBeforeExtraction -bool YES "$plist"
  plutil -insert SURequireSignedFeed -bool YES "$plist"
  plutil -insert SURequireFeedBundleIdentifier -bool YES "$plist"

  framework="$contents/Frameworks/Sparkle.framework"
  ditto "$ui_dir/Sparkle.framework" "$framework"
  helpers="$framework/Versions/B"
  "${sign[@]}" "$helpers/XPCServices/Installer.xpc"
  "${sign[@]}" --preserve-metadata=entitlements "$helpers/XPCServices/Downloader.xpc"
  "${sign[@]}" "$helpers/Autoupdate"
  "${sign[@]}" "$helpers/Updater.app"
  "${sign[@]}" "$framework"
fi
sign+=(--entitlements backend/Entitlements.plist)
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
