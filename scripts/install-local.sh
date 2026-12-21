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

if [[ -d $destination ]]; then
  osascript -e 'if application id "com.pais.handy" is running then tell application id "com.pais.handy" to quit'
  if ps -axo args= | awk -v root="$destination/Contents/" 'index($0, root) == 1 && !/mcp-stdio/ { running=1 } END { exit !running }'; then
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
