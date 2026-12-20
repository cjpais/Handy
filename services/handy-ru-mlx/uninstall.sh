#!/usr/bin/env bash
set -euo pipefail

UID_NUM="$(id -u)"
PLIST="$HOME/Library/LaunchAgents/local.handy.qwen-editor.plist"

echo "[launchd] Stopping local.handy.qwen-editor..."
launchctl bootout "gui/$UID_NUM/local.handy.qwen-editor" 2>/dev/null || true
rm -f "$PLIST"

echo "[done] LaunchAgent unloaded and removed."
echo "Note: Files under ~/Library/Application Support/com.pais.handy were preserved."
