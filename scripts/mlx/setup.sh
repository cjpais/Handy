#!/usr/bin/env bash
# Install the MLX transcription engines Handy uses for MLX models on Apple
# Silicon: mlx-whisper (Whisper models) and mlx-audio (Cohere Transcribe 2).
#
# Handy also does this automatically when you download an MLX model; running
# this by hand only helps if that step failed (for example because it needs a
# Python 3.12 the app could not find). It creates a private venv under Handy's
# app data folder and installs both packages into it.
set -euo pipefail

VENV="${HANDY_MLX_VENV:-$HOME/Library/Application Support/com.pais.handy/mlx-venv}"

if command -v uv >/dev/null 2>&1; then
  uv venv "$VENV" --python 3.12
  uv pip install --python "$VENV/bin/python" mlx-whisper mlx-audio
else
  python3 -m venv "$VENV"
  "$VENV/bin/python" -m pip install --upgrade pip mlx-whisper mlx-audio
fi

"$VENV/bin/python" - <<'EOF'
import mlx.core
import mlx_audio
import mlx_whisper

print(
    "MLX engines ready: mlx-whisper (Whisper), mlx-audio (Cohere Transcribe 2), mlx",
    mlx.core.__version__,
)
EOF
