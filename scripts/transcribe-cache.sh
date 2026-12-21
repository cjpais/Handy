#!/bin/bash
# Shared build environment helpers sourced by scripts/build-macos.sh and scripts/check.sh.

handy_configure_build_env() {
  local cargo_target_dir=${1:-${CARGO_TARGET_DIR:-backend/target}}
  export CMAKE_POLICY_VERSION_MINIMUM=${CMAKE_POLICY_VERSION_MINIMUM:-3.5}

  if [[ -z ${CMAKE_GENERATOR:-} ]] && command -v ninja >/dev/null 2>&1; then
    export CMAKE_GENERATOR=Ninja
  fi

  if [[ -n ${RUSTC_WRAPPER:-} && "$(basename -- "$RUSTC_WRAPPER")" == "sccache" ]]; then
    export CMAKE_C_COMPILER_LAUNCHER=${CMAKE_C_COMPILER_LAUNCHER:-$RUSTC_WRAPPER}
    export CMAKE_CXX_COMPILER_LAUNCHER=${CMAKE_CXX_COMPILER_LAUNCHER:-$RUSTC_WRAPPER}
  fi

  handy_transcribe_cache_prepare
  handy_clean_stale_cmake_generators "$cargo_target_dir"
}

handy_clean_stale_cmake_generators() {
  local cargo_target_dir=$1
  [[ -n ${CMAKE_GENERATOR:-} && -d $cargo_target_dir ]] || return 0

  local cache prev dir
  while IFS= read -r cache; do
    [[ -n $cache ]] || continue
    prev=$(awk -F= '/^CMAKE_GENERATOR:INTERNAL=/ {print $2; exit}' "$cache")
    if [[ -n $prev && $prev != "$CMAKE_GENERATOR" ]]; then
      dir=$(dirname "$cache")
      rm -rf "$cache" "$dir/CMakeFiles"
    fi
  done < <(find "$cargo_target_dir" -maxdepth 8 -path '*/build/*/out/build/CMakeCache.txt' -print 2>/dev/null)
}

handy_transcribe_cache_key() {
  local version arch sdk_version sdk_root deploy_target build_inputs_hash feature_lines
  version=$(awk '
    /^name = "transcribe-cpp-sys"$/ { found = 1; next }
    found && /^version = "/ {
      gsub(/^version = "|"$/, "")
      print
      exit
    }
  ' backend/Cargo.lock)
  [[ -n $version ]] || return 1

  arch=$(uname -m)
  sdk_version=$(xcrun --sdk macosx --show-sdk-version 2>/dev/null || echo unknown)
  sdk_root=${SDKROOT:-$(xcrun --sdk macosx --show-sdk-path 2>/dev/null || echo default)}
  deploy_target=${MACOSX_DEPLOYMENT_TARGET:-default}
  feature_lines=$(grep -h 'transcribe-cpp' backend/Cargo.toml backend/crates/handy-engine-supervisor/Cargo.toml 2>/dev/null || true)

  build_inputs_hash=$(
    printf '%s\0' \
      "$sdk_root" \
      "${CC:-}" \
      "${CXX:-}" \
      "${CFLAGS:-}" \
      "${CXXFLAGS:-}" \
      "${CMAKE_ARGS:-}" \
      "${TRANSCRIBE_CMAKE_ARGS:-}" \
      "${CMAKE_TOOLCHAIN_FILE:-}" \
      "$feature_lines" \
      | shasum -a 256 | awk '{print substr($1, 1, 16)}'
  )
  printf '%s-%s-sdk%s-min%s-%s' "$version" "$arch" "$sdk_version" "$deploy_target" "$build_inputs_hash"
}

handy_transcribe_cache_prepare() {
  HANDY_TRANSCRIBE_CACHE_TARGET=""
  if [[ ${HANDY_NO_TRANSCRIBE_CACHE:-0} == 1 || -n ${TRANSCRIBE_DIR:-} ]]; then
    return 0
  fi

  local key cache_root cache_dir
  key=$(handy_transcribe_cache_key) || return 0
  cache_root=${HANDY_TRANSCRIBE_CACHE_DIR:-"$HOME/Library/Caches/com.pais.handy/transcribe-cpp"}
  cache_dir="$cache_root/$key"

  if [[ -f "$cache_dir/lib/transcribe-link.json" ]]; then
    export TRANSCRIBE_DIR="$cache_dir"
  else
    HANDY_TRANSCRIBE_CACHE_TARGET="$cache_dir"
  fi
}

handy_transcribe_cache_save() {
  local profile_dir=$1
  local start_marker=${2:-}
  if [[ -z ${HANDY_TRANSCRIBE_CACHE_TARGET:-} || -f "$HANDY_TRANSCRIBE_CACHE_TARGET/lib/transcribe-link.json" ]]; then
    return 0
  fi
  [[ -d "$profile_dir/build" ]] || return 0

  local manifest out_dir parent stage lock_dir
  if [[ -n $start_marker && -e $start_marker ]]; then
    manifest=$(
      find "$profile_dir/build" -maxdepth 6 \
        -path '*transcribe-cpp-sys*/out/lib/transcribe-link.json' \
        -newer "$start_marker" -print 2>/dev/null | head -n 1
    )
  else
    manifest=$(
      find "$profile_dir/build" -maxdepth 6 \
        -path '*transcribe-cpp-sys*/out/lib/transcribe-link.json' \
        -print 2>/dev/null | head -n 1
    )
  fi
  [[ -n $manifest ]] || return 0
  out_dir=$(dirname "$(dirname "$manifest")")
  [[ -d "$out_dir/lib" && -d "$out_dir/include" ]] || return 0

  parent=$(dirname "$HANDY_TRANSCRIBE_CACHE_TARGET")
  mkdir -p "$parent"
  stage=$(mktemp -d "$parent/.stage.XXXXXX")
  if ! cp -R "$out_dir/lib" "$out_dir/include" "$stage/" \
    || [[ ! -f "$stage/lib/transcribe-link.json" ]]; then
    rm -rf "$stage"
    return 0
  fi

  lock_dir="${HANDY_TRANSCRIBE_CACHE_TARGET}.lock"
  if mkdir "$lock_dir" 2>/dev/null; then
    if [[ ! -f "$HANDY_TRANSCRIBE_CACHE_TARGET/lib/transcribe-link.json" ]]; then
      rm -rf "$HANDY_TRANSCRIBE_CACHE_TARGET"
      mv "$stage" "$HANDY_TRANSCRIBE_CACHE_TARGET"
    else
      rm -rf "$stage"
    fi
    rmdir "$lock_dir" 2>/dev/null || true
  else
    rm -rf "$stage"
  fi
}
