#!/usr/bin/env bash
set -euo pipefail

HANDY_DIR="$HOME/Library/Application Support/com.pais.handy"
EDITOR_DIR="$HANDY_DIR/LocalEditor"
MODELS_DIR="$HANDY_DIR/models"
VENV_PY="$EDITOR_DIR/editor-env/bin/python"

ALL_MODELS=0
for arg in "$@"; do
  case "$arg" in
    --all-models) ALL_MODELS=1 ;;
    -h|--help)
      echo "Usage: $0 [--all-models]"
      echo "  default:      GigaAM-Multilingual-v2.gguf + Qwen3-4B-Instruct-2507-4bit"
      echo "  --all-models: also downloads Nemotron-Fast-Live.gguf + Qwen2.5-1.5B-Instruct-4bit"
      exit 0
      ;;
    *)
      echo "Unknown option: $arg" >&2
      exit 1
      ;;
  esac
done

if [[ ! -x "$VENV_PY" ]]; then
  echo "Error: Python venv not found at $VENV_PY. Run ./install.sh first." >&2
  exit 1
fi

mkdir -p "$MODELS_DIR" "$EDITOR_DIR"

"$VENV_PY" - "$MODELS_DIR" "$EDITOR_DIR" "$ALL_MODELS" <<'PY'
import pathlib, shutil, sys
from huggingface_hub import hf_hub_download, snapshot_download

models_dir = pathlib.Path(sys.argv[1])
editor_dir = pathlib.Path(sys.argv[2])
all_models = sys.argv[3] == "1"

asr_models = [
    ("handy-computer/gigaam-multilingual-v2-e2e-rnnt-gguf", "gigaam-multilingual-v2-e2e-rnnt-Q8_0.gguf", "GigaAM-Multilingual-v2.gguf"),
]
if all_models:
    asr_models.append(
        ("handy-computer/nemotron-labs-unified-asr-0.6b-gguf", "nemotron-labs-unified-asr-0.6b-Q8_0.gguf", "Nemotron-Fast-Live.gguf")
    )

for repo_id, filename, target_name in asr_models:
    target = models_dir / target_name
    if target.exists() and target.stat().st_size > 10_000_000:
        print(f"[skip] ASR model already exists: {target.name}")
        continue
    print(f"[download] {repo_id}/{filename} -> {target.name}")
    cached = hf_hub_download(repo_id=repo_id, filename=filename)
    shutil.copy2(cached, target)

llm_models = [
    ("mlx-community/Qwen3-4B-Instruct-2507-4bit", "Qwen3-4B-Instruct-2507-4bit"),
]
if all_models:
    llm_models.append(
        ("mlx-community/Qwen2.5-1.5B-Instruct-4bit", "Qwen2.5-1.5B-Instruct-4bit")
    )

for repo_id, folder in llm_models:
    target_dir = editor_dir / folder
    if (target_dir / "config.json").exists() and any(target_dir.glob("*.safetensors")):
        print(f"[skip] MLX model already exists: {folder}")
        continue
    print(f"[download] {repo_id} -> {target_dir}")
    snapshot_download(repo_id=repo_id, local_dir=str(target_dir))

print("[done] All requested models are ready.")
PY
