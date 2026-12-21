#!/bin/bash
set -euo pipefail
cd "$(dirname "$0")/.."

cargo_target_dir=${CARGO_TARGET_DIR:-backend/target}
# shellcheck source=scripts/transcribe-cache.sh
source scripts/transcribe-cache.sh
handy_configure_build_env "$cargo_target_dir"

plutil -lint backend/Info.plist backend/Entitlements.plist
cargo fmt --manifest-path backend/Cargo.toml --all -- --check

swift_common=(--package-path macos-ui)
if [[ -n ${HANDY_SWIFT_SCRATCH_PATH:-} ]]; then
  swift_common+=(--scratch-path "$HANDY_SWIFT_SCRATCH_PATH")
fi

# Compile Rust and Swift test targets in parallel, then run tests without compiler CPU contention.
work_dir=$(mktemp -d)
swift_log="$work_dir/swift-build.log"
build_start="$work_dir/cargo-start"
swift_pid=""
cleanup() {
  if [[ -n $swift_pid ]]; then
    kill "$swift_pid" 2>/dev/null || true
    wait "$swift_pid" 2>/dev/null || true
  fi
  rm -rf "$work_dir"
}
trap cleanup EXIT

swift build "${swift_common[@]}" --build-tests >"$swift_log" 2>&1 &
swift_pid=$!

touch "$build_start"
rust_status=0
(
  cargo clippy --locked --manifest-path backend/Cargo.toml --target-dir "$cargo_target_dir" --all-targets \
    && cargo test --locked --manifest-path backend/Cargo.toml --target-dir "$cargo_target_dir" --no-run
) || rust_status=$?

if (( rust_status != 0 )); then
  kill "$swift_pid" 2>/dev/null || true
  wait "$swift_pid" 2>/dev/null || true
  swift_pid=""
  cat "$swift_log"
  exit "$rust_status"
fi

swift_status=0
wait "$swift_pid" || swift_status=$?
swift_pid=""
cat "$swift_log"
if (( swift_status != 0 )); then
  exit "$swift_status"
fi

cargo test --locked --manifest-path backend/Cargo.toml --target-dir "$cargo_target_dir"
swift test "${swift_common[@]}" --skip-build

handy_transcribe_cache_save "$cargo_target_dir/debug" "$build_start"
