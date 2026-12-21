#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
HANDY_DIR="$HOME/Library/Application Support/com.pais.handy"
HOOKS_DIR="$HANDY_DIR/hooks"
EDITOR_DIR="$HANDY_DIR/LocalEditor"
MODELS_DIR="$HANDY_DIR/models"
LAUNCH_DIR="$HOME/Library/LaunchAgents"
MANIFEST_PATH="$HANDY_DIR/.handy-ru-mlx-manifest.json"
HELPERS="$ROOT_DIR/scripts/install_helpers.py"
DEFAULT_PORT=61966
DEFAULT_MODEL="Qwen3-4B-Instruct-2507-4bit"

SKIP_BREW=0
SKIP_MODELS=0
SKIP_VENV=0
ALL_MODELS=0
KEEP_SETTINGS=0
NO_START=0
FORCE=0

for arg in "$@"; do
  case "$arg" in
    --skip-brew) SKIP_BREW=1 ;;
    --skip-models) SKIP_MODELS=1 ;;
    --skip-venv) SKIP_VENV=1 ;;
    --all-models) ALL_MODELS=1 ;;
    --keep-settings) KEEP_SETTINGS=1 ;;
    --no-start) NO_START=1 ;;
    --force) FORCE=1 ;;
    -h|--help)
      cat <<'EOF'
Usage: ./install.sh [options]

Options:
  --skip-brew       Do not install python@3.12 via Homebrew
  --skip-venv       Skip creating/updating LocalEditor Python venv
  --skip-models     Do not download HuggingFace ASR/LLM models
  --all-models      Also download Nemotron-Fast-Live + Qwen2.5-1.5B-Instruct-4bit
  --keep-settings   Keep existing Handy settings_store.json untouched
  --no-start        Do not load the LaunchAgent after installation
  --force           Overwrite customized managed hooks/editor files (backs up first)
EOF
      exit 0
      ;;
    *)
      echo "Unknown option: $arg" >&2
      exit 1
      ;;
  esac
done

if [[ "$(uname -s)" != "Darwin" ]]; then
  echo "Error: This setup targets macOS (Apple Silicon)." >&2
  exit 1
fi

if [[ "$(uname -m)" != "arm64" ]]; then
  echo "Warning: MLX requires Apple Silicon (arm64). Detected $(uname -m)." >&2
fi

if [[ "$SKIP_BREW" -eq 0 ]] && command -v brew >/dev/null 2>&1; then
  if ! command -v python3.12 >/dev/null 2>&1; then
    echo "[brew] Installing python@3.12..."
    brew install python@3.12
  fi
fi

if [[ ! -d "/Applications/Handy.app" ]]; then
  echo "[info] /Applications/Handy.app not found. Build and install this fork via './scripts/install-local.sh' (do not install stock Handy via Homebrew)."
fi

PYTHON_BIN=""
for candidate in /opt/homebrew/bin/python3.12 /usr/local/bin/python3.12 "$(command -v python3.12 2>/dev/null || true)" "$(command -v python3 2>/dev/null || true)"; do
  if [[ -n "$candidate" && -x "$candidate" ]]; then
    PYTHON_BIN="$candidate"
    break
  fi
done

if [[ -z "$PYTHON_BIN" ]]; then
  echo "Error: Python 3.12+ not found. Install it via 'brew install python@3.12'." >&2
  exit 1
fi
echo "[python] Using $PYTHON_BIN ($("$PYTHON_BIN" --version))"

mkdir -p "$HOOKS_DIR" "$EDITOR_DIR" "$MODELS_DIR" "$LAUNCH_DIR"

FORCE_ARGS=()
if [[ "$FORCE" -eq 1 ]]; then
  FORCE_ARGS=(--force)
fi

report_status() {
  local label="$1"
  local status="$2"
  case "$status" in
    installed) echo "[install] $label" ;;
    updated) echo "[update] $label" ;;
    force-updated) echo "[force-update] $label (previous version backed up)" ;;
    preserved) echo "[preserve] Keeping customized $label (pass --force to overwrite)" ;;
    unchanged) ;;
  esac
}

echo "[hooks] Installing transcription hook and RU IT dictionary..."
for f in contexts.json metrics.py personal.py ru.json; do
  st="$("$PYTHON_BIN" "$HELPERS" install-file \
    --src "$ROOT_DIR/hooks/$f" \
    --dst "$HOOKS_DIR/$f" \
    --manifest "$MANIFEST_PATH" \
    --key "hooks/$f" \
    --mode 644 \
    ${FORCE_ARGS[@]+"${FORCE_ARGS[@]}"})"
  report_status "hooks/$f" "$st"
done

if [[ ! -f "$HOOKS_DIR/personal.json" ]]; then
  cp "$ROOT_DIR/hooks/personal.json" "$HOOKS_DIR/personal.json"
  chmod 600 "$HOOKS_DIR/personal.json"
  echo "[install] hooks/personal.json"
else
  echo "[preserve] Keeping existing hooks/personal.json"
fi

st="$("$PYTHON_BIN" "$HELPERS" install-hook \
  --src "$ROOT_DIR/hooks/transcription" \
  --dst "$HOOKS_DIR/transcription" \
  --python-bin "$PYTHON_BIN" \
  --manifest "$MANIFEST_PATH" \
  --key "hooks/transcription" \
  ${FORCE_ARGS[@]+"${FORCE_ARGS[@]}"})"
report_status "hooks/transcription" "$st"

echo "[editor] Installing LocalEditor MLX server..."
EDITOR_FILES=(
  editcore.py
  evolve.py
  fastcore.py
  guard.py
  opencode_prompt.py
  prompt_gen.py
  server.py
  voice_context.py
  voice_route.py
)
for f in "${EDITOR_FILES[@]}"; do
  st="$("$PYTHON_BIN" "$HELPERS" install-file \
    --src "$ROOT_DIR/local-editor/$f" \
    --dst "$EDITOR_DIR/$f" \
    --manifest "$MANIFEST_PATH" \
    --key "LocalEditor/$f" \
    --mode 644 \
    ${FORCE_ARGS[@]+"${FORCE_ARGS[@]}"})"
  report_status "LocalEditor/$f" "$st"
done

if [[ "$SKIP_VENV" -eq 0 ]]; then
  if [[ ! -x "$EDITOR_DIR/editor-env/bin/python" ]]; then
    echo "[venv] Creating $EDITOR_DIR/editor-env..."
    "$PYTHON_BIN" -m venv "$EDITOR_DIR/editor-env"
  fi
  echo "[venv] Installing Python dependencies..."
  "$EDITOR_DIR/editor-env/bin/pip" install --upgrade pip >/dev/null
  "$EDITOR_DIR/editor-env/bin/pip" install -r "$ROOT_DIR/local-editor/requirements.txt"
else
  echo "[venv] Skipped (--skip-venv)."
fi

LOCAL_JSON="$EDITOR_DIR/local.json"
LOCAL_INFO="$("$PYTHON_BIN" "$HELPERS" ensure-local-config \
  --path "$LOCAL_JSON" \
  --port "$DEFAULT_PORT" \
  --model "$DEFAULT_MODEL")"

PORT="$("$PYTHON_BIN" -c 'import json,sys; print(json.loads(sys.argv[1])["port"])' "$LOCAL_INFO")"
MODEL="$("$PYTHON_BIN" -c 'import json,sys; print(json.loads(sys.argv[1])["model"])' "$LOCAL_INFO")"
TOKEN="$("$PYTHON_BIN" -c 'import json,sys; print(json.loads(sys.argv[1])["token"])' "$LOCAL_INFO")"
CREATED="$("$PYTHON_BIN" -c 'import json,sys; print("1" if json.loads(sys.argv[1])["created"] else "0")' "$LOCAL_INFO")"

if [[ "$CREATED" -eq 1 ]]; then
  echo "[auth] Generated new local.json with local-only defaults and random Bearer token"
else
  echo "[auth] Preserving existing local.json (port=$PORT, model=$MODEL)"
fi

SETTINGS_DST="$HANDY_DIR/settings_store.json"
if [[ "$KEEP_SETTINGS" -eq 0 ]]; then
  MERGE_INFO="$("$PYTHON_BIN" "$HELPERS" merge-settings \
    --template "$ROOT_DIR/config/settings_store.template.json" \
    --dst "$SETTINGS_DST" \
    --token "$TOKEN" \
    --port "$PORT" \
    --model "$MODEL")"
  MERGE_STATUS="$("$PYTHON_BIN" -c 'import json,sys; print(json.loads(sys.argv[1])["status"])' "$MERGE_INFO")"
  MERGE_BACKUP="$("$PYTHON_BIN" -c 'import json,sys; print(json.loads(sys.argv[1]).get("backup") or "")' "$MERGE_INFO")"
  case "$MERGE_STATUS" in
    created) echo "[config] Wrote settings_store.json" ;;
    merged)
      if [[ -n "$MERGE_BACKUP" ]]; then
        echo "[config] Backed up existing settings_store.json -> $(basename "$MERGE_BACKUP")"
      fi
      echo "[config] Merged LocalEditor settings into settings_store.json (existing profiles/secrets preserved)"
      ;;
    unchanged) echo "[config] settings_store.json already up to date" ;;
  esac
else
  echo "[config] Preserving existing settings_store.json (--keep-settings)"
fi

if [[ "$SKIP_MODELS" -eq 0 ]]; then
  if [[ "$ALL_MODELS" -eq 1 ]]; then
    "$ROOT_DIR/scripts/download-models.sh" --all-models
  else
    "$ROOT_DIR/scripts/download-models.sh"
  fi
else
  echo "[models] Skipped (--skip-models). Run ./scripts/download-models.sh later."
fi

EDITOR_PLIST="$LAUNCH_DIR/local.handy.qwen-editor.plist"
st="$("$PYTHON_BIN" "$HELPERS" install-plist \
  --src "$ROOT_DIR/launchd/local.handy.qwen-editor.plist.tmpl" \
  --dst "$EDITOR_PLIST" \
  --home-dir "$HOME" \
  --manifest "$MANIFEST_PATH" \
  --key "LaunchAgents/local.handy.qwen-editor.plist" \
  ${FORCE_ARGS[@]+"${FORCE_ARGS[@]}"})"
report_status "LaunchAgents/local.handy.qwen-editor.plist" "$st"

if [[ "$NO_START" -eq 0 ]]; then
  UID_NUM="$(id -u)"
  echo "[launchd] Reloading local.handy.qwen-editor..."
  launchctl bootout "gui/$UID_NUM/local.handy.qwen-editor" 2>/dev/null || true
  launchctl bootstrap "gui/$UID_NUM" "$EDITOR_PLIST"

  echo "[check] Waiting for LocalEditor on http://127.0.0.1:$PORT/status..."
  READY=0
  for _ in $(seq 1 30); do
    if curl -fsS -H "Authorization: Bearer $TOKEN" "http://127.0.0.1:$PORT/status" >/dev/null 2>&1; then
      READY=1
      break
    fi
    sleep 1
  done
  if [[ "$READY" -eq 1 ]]; then
    echo "[ok] LocalEditor is running:"
    curl -fsS -H "Authorization: Bearer $TOKEN" "http://127.0.0.1:$PORT/status"
    echo ""
  else
    echo "[warn] LocalEditor did not respond within 30s (model may still be loading)."
  fi
fi

cat <<'EOF'

============================================================
Installation complete!

Final manual step on macOS (TCC privacy permissions):
  1. System Settings -> Privacy & Security -> Microphone -> enable Handy.app
  2. System Settings -> Privacy & Security -> Accessibility -> enable Handy.app
  3. Build/install Handy from this repo with './scripts/install-local.sh' and restart Handy.app.

Default push-to-talk hotkeys (editable in Handy settings):
  - Right Command: fast transcription + RU IT dictionary hook
  - Left Ctrl + Left Option: transcription + local Qwen3-4B MLX cleanup
============================================================
EOF
