#!/bin/bash
set -euo pipefail
cd "$(dirname "$0")/.."

if [[ -z ${HANDY_SIGN_IDENTITY:-} ]]; then
  identities=$(security find-identity -v -p codesigning)
  HANDY_SIGN_IDENTITY=$(awk -F '"' '$2 ~ /^Apple Development:/ { print $2; exit }' <<< "$identities")
  if [[ -z $HANDY_SIGN_IDENTITY && $identities == *'"Handy Local Dev"'* ]]; then
    HANDY_SIGN_IDENTITY='Handy Local Dev'
  fi
  if [[ -z $HANDY_SIGN_IDENTITY && ${HANDY_ALLOW_ADHOC:-0} != 1 ]]; then
    echo 'Set HANDY_SIGN_IDENTITY to an installed certificate or HANDY_ALLOW_ADHOC=1 to accept permission resets.' >&2
    exit 1
  fi
fi
export HANDY_SIGN_IDENTITY
./scripts/build-macos.sh release

destination=/Applications/Handy.app
stage=$(mktemp -d /Applications/.handy.XXXXXX)
cleanup() {
  if [[ -d $stage/previous.app && ! -e $destination ]]; then
    mv "$stage/previous.app" "$destination" || return 1
  fi
  rm -rf "$stage"
}
trap cleanup EXIT
ditto backend/target/release/Handy.app "$stage/Handy.app"
codesign --verify --deep --strict "$stage/Handy.app"

list_running_pids() {
  local filter=$1
  local ps_out
  ps_out=$(ps -axo pid=,args=) || return
  awk -v root="$destination/Contents/" -v helper="$destination/Contents/Helpers/HandyUI" -v filter="$filter" '
    {
      pid = $1
      sub(/^[[:space:]]*[0-9]+[[:space:]]+/, "")
      if (index($0, root) != 1) next
      rest = substr($0, length(root) + 1)
      # Preserve live MCP stdio bridges regardless of executable name (exact first arg == mcp-stdio).
      if (rest ~ /^MacOS\/[^[:space:]]+[[:space:]]+mcp-stdio([[:space:]]|$)/) next
      is_legacy_helper = (substr($0, 1, length(helper)) == helper) && (length($0) == length(helper) || substr($0, length(helper) + 1, 1) == " ")
      if (filter == "non-helper" && !is_legacy_helper) print pid
      else if (filter == "legacy-helper" && is_legacy_helper) print pid
      else if (filter == "all") print pid
    }' <<< "$ps_out"
}

if [[ -d $destination ]]; then
  osascript -e 'if application id "com.pais.handy" is running then tell application id "com.pais.handy" to quit' || true
  non_helper=""
  for _ in $(seq 1 25); do
    non_helper=$(list_running_pids non-helper)
    [[ -z $non_helper ]] && break
    sleep 0.2
  done
  if [[ -z $non_helper ]]; then
    legacy_helpers=$(list_running_pids legacy-helper)
    while IFS= read -r pid; do
      [[ -n $pid ]] && kill "$pid" 2>/dev/null || true
    done <<< "$legacy_helpers"
    if [[ -n $legacy_helpers ]]; then
      for _ in $(seq 1 10); do
        legacy_helpers=$(list_running_pids legacy-helper)
        [[ -z $legacy_helpers ]] && break
        sleep 0.2
      done
    fi
  fi
  remaining=$(list_running_pids all)
  if [[ -n $remaining ]]; then
    echo 'Quit Handy and its engine before reinstalling.' >&2
    exit 1
  fi
  mv "$destination" "$stage/previous.app"
fi
mv "$stage/Handy.app" "$destination"
if [[ -d $stage/previous.app && ! -e /Applications/Handy.orig.app ]]; then
  mv "$stage/previous.app" /Applications/Handy.orig.app
fi
open "$destination"
