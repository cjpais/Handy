#!/bin/bash
set -euo pipefail
cd "$(dirname "$0")/.."

configuration=${1:-release}
case "$configuration" in
  debug) profile=dev ;;
  release) profile=release ;;
  *) echo "usage: $0 [debug|release]" >&2; exit 2 ;;
esac

export CMAKE_POLICY_VERSION_MINIMUM=${CMAKE_POLICY_VERSION_MINIMUM:-3.5}
cargo build --locked --manifest-path backend/Cargo.toml --target-dir backend/target \
  --profile "$profile" --bin handy-engine
swift_build=(swift build --package-path macos-ui -c "$configuration" --product HandyUI)
"${swift_build[@]}"
ui_dir=$("${swift_build[@]}" --show-bin-path)

out="backend/target/$configuration"
stage=$(mktemp -d "$out/handy.XXXXXX")
trap 'rm -rf "$stage"' EXIT
app="$stage/Handy.app"
contents="$app/Contents"
mkdir -p "$contents/MacOS" "$contents/Resources"
install -m 755 "$ui_dir/HandyUI" "$out/handy-engine" "$contents/MacOS/"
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
rm -rf "$out/Handy.app"
mv "$app" "$out/Handy.app"
echo "Built $out/Handy.app (signed with: $identity)"
