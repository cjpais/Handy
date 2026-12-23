#!/usr/bin/env python3
"""Regenerate src-tauri/src/mlx/catalog.json.

The MLX catalog lists the models Handy can run on Apple's MLX runtime, with
every quantization its publishers ship on the Hub. Two engine families live
here:

- Whisper families run through mlx-whisper (FP16 + 4-bit).
- mlx-audio families (Cohere Transcribe, Parakeet, Nemotron, Qwen3-ASR, Granite
  Speech, SenseVoice) run through mlx-audio; mlx-community publishes
  most of them as separate per-quantization repos too.

Each (family, quant) pair is one registry entry in the app (id
`mlx:{repository}`), pinned by its repo revision and the files that make up its
snapshot. Languages and capabilities mirror Handy's GGUF catalog for the same
families, so an MLX model offers what its GGUF sibling does.

Run with the MLX venv python (it needs mlx_whisper for Whisper's language list):

    ~/Library/Application Support/com.pais.handy/mlx-venv/bin/python \
        scripts/mlx/generate_catalog.py
"""

import json
import pathlib
import urllib.request

# Languages & capabilities per family, matching the GGUF catalog entries.
COHERE_V2_LANGUAGES = [
    "en", "fr", "de", "it", "es", "pt", "el", "nl", "pl", "zh", "ja", "ko", "vi", "ar",
]
EUROPEAN_25 = [
    "bg", "hr", "cs", "da", "nl", "en", "et", "fi", "fr", "de", "el", "hu", "it", "lv", "lt",
    "mt", "pl", "pt", "ro", "ru", "sk", "sl", "es", "sv", "uk",
]
NEMOTRON_35_LANGUAGES = [
    "en-US", "en-GB", "es-US", "es-ES", "fr-FR", "fr-CA", "it-IT", "pt-BR", "pt-PT", "nl-NL",
    "de-DE", "tr-TR", "ru-RU", "ar-AR", "hi-IN", "ja-JP", "ko-KR", "vi-VN", "uk-UA", "pl-PL",
    "sv-SE", "cs-CZ", "nb-NO", "da-DK", "bg-BG", "fi-FI", "hr-HR", "sk-SK", "zh-CN", "hu-HU",
    "ro-RO", "et-EE",
]
QWEN3_ASR_LANGUAGES = [
    "zh", "en", "yue", "ar", "de", "fr", "es", "pt", "id", "it", "ko", "ru", "th", "vi", "ja",
    "tr", "hi", "ms", "nl", "sv", "da", "fi", "pl", "cs", "fil", "fa", "el", "ro", "hu", "mk",
]
GRANITE_SPEECH_LANGUAGES = ["en", "fr", "de", "es", "pt", "ja"]
GRANITE_NAR_LANGUAGES = ["en", "fr", "de", "es", "pt"]
SENSEVOICE_LANGUAGES = ["zh", "yue", "en", "ja", "ko"]
ENGLISH = ["en"]

# (family id, name, description, parameters, recommended, languages (None =
# Whisper's tokenizer table), translate, languageDetection, [(quant, repo), ...])
MODELS = [
    (
        "whisper-large-v3-turbo",
        "Whisper Large v3 Turbo",
        "Whisper large on Apple's MLX runtime. Fast and accurate on Apple Silicon",
        "809M",
        True,
        None,
        True,
        True,
        [
            ("FP16", "mlx-community/whisper-large-v3-turbo"),
            ("4-bit", "mlx-community/whisper-large-v3-turbo-q4"),
        ],
    ),
    (
        "whisper-large-v3",
        "Whisper Large v3",
        "The most accurate Whisper, on Apple's MLX runtime",
        "1.55B",
        False,
        None,
        True,
        True,
        [
            ("FP16", "mlx-community/whisper-large-v3-mlx"),
            ("4-bit", "mlx-community/whisper-large-v3-mlx-4bit"),
        ],
    ),
    (
        "whisper-medium",
        "Whisper Medium",
        "Whisper medium on Apple's MLX runtime",
        "769M",
        False,
        None,
        True,
        True,
        [
            ("FP16", "mlx-community/whisper-medium-mlx"),
            ("4-bit", "mlx-community/whisper-medium-mlx-q4"),
        ],
    ),
    (
        "whisper-small",
        "Whisper Small",
        "Whisper small on Apple's MLX runtime. Light on memory",
        "244M",
        False,
        None,
        True,
        True,
        [
            ("FP16", "mlx-community/whisper-small-mlx"),
            ("4-bit", "mlx-community/whisper-small-mlx-q4"),
        ],
    ),
    (
        "whisper-base",
        "Whisper Base",
        "Whisper base on Apple's MLX runtime. Very small",
        "74M",
        False,
        None,
        True,
        True,
        [
            ("FP16", "mlx-community/whisper-base-mlx"),
            ("4-bit", "mlx-community/whisper-base-mlx-q4"),
        ],
    ),
    (
        "whisper-tiny",
        "Whisper Tiny",
        "Whisper tiny on Apple's MLX runtime. The smallest model",
        "39M",
        False,
        None,
        True,
        True,
        [
            ("FP16", "mlx-community/whisper-tiny-mlx"),
            ("4-bit", "mlx-community/whisper-tiny-mlx-q4"),
        ],
    ),
    # ── mlx-audio families (same models Handy offers as GGUF) ──
    (
        "cohere-transcribe-2.0",
        "Cohere Transcribe 2",
        "Most accurate multilingual model in 14 languages, on Apple's MLX runtime",
        "2.1B",
        False,
        COHERE_V2_LANGUAGES,
        False,
        True,
        [
            ("8-bit", "mlx-community/cohere-transcribe-2.0-8bit"),
            ("6-bit", "mlx-community/cohere-transcribe-2.0-6bit"),
            ("BF16", "mlx-community/cohere-transcribe-2.0-bf16"),
        ],
    ),
    (
        "cohere-transcribe-2.0-nano",
        "Cohere Transcribe 2 Nano",
        "The smaller Cohere Transcribe 2, on Apple's MLX runtime",
        "456M",
        False,
        COHERE_V2_LANGUAGES,
        False,
        True,
        [
            ("8-bit", "mlx-community/cohere-transcribe-2.0-nano-8bit"),
            ("6-bit", "mlx-community/cohere-transcribe-2.0-nano-6bit"),
            ("BF16", "mlx-community/cohere-transcribe-2.0-nano-bf16"),
        ],
    ),
    (
        "parakeet-tdt-0.6b-v3",
        "Parakeet TDT 0.6B v3",
        "Fast and accurate, great overall multilingual pick, on Apple's MLX runtime",
        "627M",
        False,
        EUROPEAN_25,
        False,
        True,
        [("BF16", "mlx-community/parakeet-tdt-0.6b-v3")],
    ),
    (
        "parakeet-tdt-0.6b-v2",
        "Parakeet TDT 0.6B v2",
        "Excellent English-only model, on Apple's MLX runtime",
        "618M",
        False,
        ENGLISH,
        False,
        False,
        [("BF16", "mlx-community/parakeet-tdt-0.6b-v2")],
    ),
    (
        "nemotron-3.5-asr-streaming-0.6b",
        "Nemotron 3.5 ASR Streaming 0.6B",
        "Fast and accurate transcription in 32 languages, on Apple's MLX runtime",
        "638M",
        False,
        NEMOTRON_35_LANGUAGES,
        False,
        True,
        [
            ("8-bit", "mlx-community/nemotron-3.5-asr-streaming-0.6b-8bit"),
            ("BF16", "mlx-community/nemotron-3.5-asr-streaming-0.6b"),
        ],
    ),
    (
        "nemotron-labs-unified-asr-0.6b",
        "Nemotron Labs Unified ASR 0.6B",
        "Nemotron's unified speech model in 25 European languages, on Apple's MLX runtime",
        "627M",
        False,
        EUROPEAN_25,
        False,
        True,
        [
            ("4-bit", "mlx-community/nemotron-labs-unified-asr-0.6b-4bit"),
            ("8-bit", "mlx-community/nemotron-labs-unified-asr-0.6b-8bit"),
            ("BF16", "mlx-community/nemotron-labs-unified-asr-0.6b-bf16"),
        ],
    ),
    (
        "qwen3-asr-0.6b",
        "Qwen3-ASR 0.6B",
        "Best for Chinese, Cantonese and Asian languages with English, on Apple's MLX runtime",
        "782M",
        False,
        QWEN3_ASR_LANGUAGES,
        False,
        True,
        [
            ("4-bit", "mlx-community/Qwen3-ASR-0.6B-4bit"),
            ("8-bit", "mlx-community/Qwen3-ASR-0.6B-8bit"),
            ("BF16", "mlx-community/Qwen3-ASR-0.6B-bf16"),
        ],
    ),
    (
        "qwen3-asr-1.7b",
        "Qwen3-ASR 1.7B",
        "Top accuracy across 30 languages, on Apple's MLX runtime",
        "2.0B",
        False,
        QWEN3_ASR_LANGUAGES,
        False,
        True,
        [
            ("4-bit", "mlx-community/Qwen3-ASR-1.7B-4bit"),
            ("8-bit", "mlx-community/Qwen3-ASR-1.7B-8bit"),
            ("6-bit", "mlx-community/Qwen3-ASR-1.7B-6bit"),
            ("5-bit", "mlx-community/Qwen3-ASR-1.7B-5bit"),
            ("BF16", "mlx-community/Qwen3-ASR-1.7B-bf16"),
        ],
    ),
    (
        "granite-4.0-1b-speech",
        "Granite Speech 4.0 1B",
        "IBM's Granite Speech in 6 languages, on Apple's MLX runtime",
        "2.3B",
        False,
        GRANITE_SPEECH_LANGUAGES,
        False,
        False,
        [
            ("4-bit", "mlx-community/granite-4.0-1b-speech-4bit"),
            ("5-bit", "mlx-community/granite-4.0-1b-speech-5bit"),
            ("6-bit", "mlx-community/granite-4.0-1b-speech-6bit"),
            ("8-bit", "mlx-community/granite-4.0-1b-speech-8bit"),
            ("BF16", "mlx-community/granite-4.0-1b-speech-bf16"),
        ],
    ),
    (
        "granite-speech-4.1-2b-nar",
        "Granite Speech 4.1 2B NAR",
        "IBM's Granite Speech 4.1 NAR in 5 European languages, on Apple's MLX runtime",
        "2.3B",
        False,
        GRANITE_NAR_LANGUAGES,
        False,
        False,
        [
            ("5-bit", "mlx-community/granite-speech-4.1-2b-nar-mlx-5bit"),
            ("BF16", "mlx-community/granite-speech-4.1-2b-nar-mlx"),
        ],
    ),
    (
        "sensevoice-small",
        "SenseVoice Small",
        "Instant Mandarin, Japanese, Korean and English, on Apple's MLX runtime",
        "234M",
        False,
        SENSEVOICE_LANGUAGES,
        False,
        True,
        [("FP16", "mlx-community/SenseVoiceSmall")],
    ),
]

# Files the engines never read. Skipping them keeps a download to what the
# engine actually loads.
SKIP_FILES = {".gitattributes", "README.md"}
# Some Whisper repos ship the weights twice; mlx-whisper loads
# weights.safetensors first and falls back to weights.npz, so a bare
# model.safetensors next to them is dead weight. mlx-audio repos have only
# model*.safetensors and keep it.
WEIGHT_FILES = {"weights.safetensors", "weights.npz", "model.safetensors"}


def repo_files(repo: str) -> tuple[str, list[dict], int]:
    url = f"https://huggingface.co/api/models/{repo}?blobs=true"
    with urllib.request.urlopen(url, timeout=60) as r:
        info = json.loads(r.read())

    siblings = info.get("siblings", [])
    names = {s["rfilename"] for s in siblings}
    has_preferred_weights = "weights.safetensors" in names or "weights.npz" in names

    files = []
    for s in siblings:
        name = s["rfilename"]
        if name in SKIP_FILES:
            continue
        if name in WEIGHT_FILES and name != "weights.safetensors" and name != "weights.npz":
            if has_preferred_weights or not name.endswith("safetensors"):
                continue
        files.append({"path": name, "size": int(s.get("size") or 0)})
    files.sort(key=lambda f: f["path"])
    return info["sha"], files, sum(f["size"] for f in files)


def main() -> None:
    root = pathlib.Path(__file__).resolve().parents[2]
    out_path = root / "src-tauri" / "src" / "mlx" / "catalog.json"
    out_path.parent.mkdir(parents=True, exist_ok=True)

    # mlx-whisper's own language table is the source of truth for what Whisper
    # can hear; it is baked here so the app knows before its Python engine runs.
    import mlx_whisper.tokenizer  # type: ignore

    whisper_languages = list(mlx_whisper.tokenizer.LANGUAGES.keys())

    models = []
    for family, name, description, parameters, recommended, languages, translate, detect, quants in MODELS:
        entries = []
        for quant, repo in quants:
            revision, files, size = repo_files(repo)
            entries.append(
                {
                    "quant": quant,
                    "repository": repo,
                    "revision": revision,
                    "sizeBytes": size,
                    "files": files,
                }
            )
            print(f"{repo} @ {revision[:10]} — {size / 1e6:.1f} MB, {len(files)} file(s)")
        models.append(
            {
                "id": family,
                "name": name,
                "description": description,
                "parameters": parameters,
                "recommended": recommended,
                "languages": whisper_languages if languages is None else languages,
                "translate": translate,
                "languageDetection": detect,
                "quants": entries,
            }
        )

    catalog = {"schema": 1, "models": models}
    out_path.write_text(json.dumps(catalog, indent=2, ensure_ascii=False) + "\n")
    print(f"wrote {out_path}")


if __name__ == "__main__":
    main()
