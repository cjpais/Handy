#!/usr/bin/env bash
# Signs the desktop packages in a directory and writes the latest.json the
# updater reads (plugins.updater.endpoints in src-tauri/tauri.conf.json):
#
#   scripts/ci/updater-manifest.sh <dir> <tag> <owner/repo>
#
# Needs TAURI_SIGNING_PRIVATE_KEY and TAURI_SIGNING_PRIVATE_KEY_PASSWORD, and
# jq and minisign installed.
set -euo pipefail

dir="$1" tag="$2" repo="$3"
root="$(cd "$(dirname "$0")/../.." && pwd)"

if [ -z "${TAURI_SIGNING_PRIVATE_KEY:-}" ]; then
  echo "ERROR: TAURI_SIGNING_PRIVATE_KEY is not set" >&2
  exit 1
fi

work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
jq -r '.plugins.updater.pubkey' "$root/src-tauri/tauri.conf.json" | base64 -d >"$work/updater.pub"

platforms='{}'
# The updater looks its package up as <os>-<arch>-<bundle>.
add() {
  local target="$1" files
  shift
  files=("$@")
  if [ "${#files[@]}" -eq 0 ]; then
    echo "No package for $target yet"
    return
  fi
  if [ "${#files[@]}" -ne 1 ]; then
    echo "ERROR: expected one package for $target, found: ${files[*]}" >&2
    exit 1
  fi

  local file="${files[0]}"
  rm -f "$file.sig"
  "$root/node_modules/.bin/tauri" signer sign "$file" >/dev/null
  # Installed apps only accept the key in tauri.conf.json.
  base64 -d "$file.sig" >"$work/package.minisig"
  minisign -Vqm "$file" -p "$work/updater.pub" -x "$work/package.minisig"

  platforms="$(jq \
    --arg target "$target" \
    --arg url "https://github.com/$repo/releases/download/$tag/$(basename "$file")" \
    --rawfile signature "$file.sig" \
    '.[$target] = {signature: ($signature | rtrimstr("\n")), url: $url}' <<<"$platforms")"
  echo "Signed $(basename "$file") for $target"
}

shopt -s nullglob
add linux-x86_64-appimage "$dir"/*_amd64.AppImage
add linux-x86_64-deb "$dir"/*_amd64.deb
add linux-x86_64-rpm "$dir"/*.x86_64.rpm
add linux-x86_64-pacman "$dir"/*-x86_64.pkg.tar.zst

if [ "$platforms" = '{}' ]; then
  echo "ERROR: no packages in $dir" >&2
  exit 1
fi

jq -n \
  --arg version "${tag#v}" \
  --arg pub_date "$(date -u +%Y-%m-%dT%H:%M:%SZ)" \
  --argjson platforms "$platforms" \
  '{version: $version, pub_date: $pub_date, platforms: $platforms}' >"$dir/latest.json"
