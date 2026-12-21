#!/usr/bin/env bash
# Used by both the macOS Tauri bundle hook and the release workflow.
set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")/.."
target="${1:-${TAURI_ENV_ARCH:-$(uname -m)}}"
case "$target" in
  arm64|aarch64|aarch64-apple-darwin) arch=arm64 ;;
  x86_64|x86_64-apple-darwin) arch=x86_64 ;;
  *) echo "Unsupported HandyUI target: $target" >&2; exit 1 ;;
esac

stage=src-tauri/target/handy-ui
if [[ "${HANDY_UI_PREBUILT:-0}" != 1 ]]; then
  build=(swift build --package-path macos-ui -c release --arch "$arch" --product HandyUI)
  "${build[@]}"
  bin_dir="$("${build[@]}" --show-bin-path)"
  mkdir -p "$stage"
  install -m 755 "$bin_dir/HandyUI" "$stage/HandyUI"
fi
lipo "$stage/HandyUI" -verify_arch "$arch"

# Tauri treats macOS.files as resources. Sign the nested executable before
# the bundler seals the outer app, using the release identity in CI.
identity="${APPLE_SIGNING_IDENTITY:--}"
timestamp=--timestamp=none
if [[ "$identity" == "Developer ID Application:"* ]]; then
  timestamp=--timestamp
fi
codesign --force --options runtime "$timestamp" --sign "$identity" "$stage/HandyUI"
codesign --verify --strict "$stage/HandyUI"
