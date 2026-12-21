#!/bin/bash
set -euo pipefail
cd "$(dirname "$0")/.."

cargo_target_dir=${CARGO_TARGET_DIR:-backend/target}
# shellcheck source=scripts/transcribe-cache.sh
source scripts/transcribe-cache.sh
handy_configure_build_env "$cargo_target_dir"

plutil -lint backend/Info.plist backend/Entitlements.plist
cargo fmt --manifest-path backend/Cargo.toml --all -- --check

swift_test=(swift test --package-path macos-ui)
if [[ -n ${HANDY_SWIFT_SCRATCH_PATH:-} ]]; then
  swift_test+=(--scratch-path "$HANDY_SWIFT_SCRATCH_PATH")
fi

swift_log=$(mktemp)
trap 'rm -f "$swift_log"' EXIT
"${swift_test[@]}" >"$swift_log" 2>&1 &
swift_pid=$!

rust_status=0
(
  cargo clippy --locked --manifest-path backend/Cargo.toml --target-dir "$cargo_target_dir" --all-targets
  cargo test --locked --manifest-path backend/Cargo.toml --target-dir "$cargo_target_dir"
) || rust_status=$?

if (( rust_status != 0 )); then
  kill "$swift_pid" 2>/dev/null || true
  wait "$swift_pid" 2>/dev/null || true
  cat "$swift_log"
  exit "$rust_status"
fi

swift_status=0
wait "$swift_pid" || swift_status=$?
cat "$swift_log"
if (( swift_status != 0 )); then
  exit "$swift_status"
fi

handy_transcribe_cache_save "$cargo_target_dir/debug"
