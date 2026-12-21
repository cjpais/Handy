#!/bin/sh
set -eu
cd "$(dirname "$0")/.."

export CMAKE_POLICY_VERSION_MINIMUM="${CMAKE_POLICY_VERSION_MINIMUM:-3.5}"
plutil -lint backend/Info.plist backend/Entitlements.plist
cargo fmt --manifest-path backend/Cargo.toml --all -- --check
cargo clippy --locked --manifest-path backend/Cargo.toml --all-targets
cargo test --locked --manifest-path backend/Cargo.toml
swift test --package-path macos-ui
