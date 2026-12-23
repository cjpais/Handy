#!/usr/bin/env python3
"""Regenerate src-tauri/src/mlx/catalog.json.

The MLX catalog lists the models Handy can run on Apple's MLX runtime, with
every quantization published for them on the Hub. Two engine families live
here:

- Whisper families run through mlx-whisper.
- mlx-audio families (Cohere Transcribe, Parakeet, Nemotron, Qwen3-ASR, Granite
  Speech, SenseVoice, ...) run through mlx-audio.

Quantizations are discovered from Hugging Face rather than listed by hand: for
each family the generator searches `mlx-community` for repos named after the
family's base repo plus a quantization suffix (`-4bit`, `-5bit`, `-6bit`,
`-8bit`, `-bf16`, `-fp16`, `-fp32`, `-q4`, ...), keeps only repos both MLX
engines can actually load, and labels each with its bit count (or BF16 / FP16 /
FP32 for full-precision weights). Excluded on purpose:

- repos whose quantization mode is not stock MLX (mxfp4 / mxfp8 / nvfp4);
- Whisper repos that ship only `model.safetensors` (mlx-whisper needs
  `weights.safetensors` or `weights.npz`);
- fine-tunes and language variants (their suffix is not a quantization token).

Each (family, quant) pair is one registry entry in the app (id
`mlx:{repository}`), pinned by its repo revision and the files that make up its
snapshot. Languages and capabilities mirror Handy's GGUF catalog for the same
families, so an MLX model offers what its GGUF sibling does. The family's
default quantization is listed first.

Run with the MLX venv python (it needs mlx_whisper for Whisper's language list):

    ~/Library/Application Support/com.pais.handy/mlx-venv/bin/python \
        scripts/mlx/generate_catalog.py
"""

import json
import pathlib
import re
import time
import urllib.parse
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

# A family:
#   id, base repo leaf on mlx-community, engine ("whisper" | "mlx_audio"),
#   arch the config must classify as, name, description, parameters,
#   recommended, languages (None = Whisper's tokenizer table), translate,
#   languageDetection, default quant label, fallback float label for repos
#   whose config has neither a quantization block nor a dtype.
FAMILIES = [
    ("whisper-large-v3-turbo", "whisper-large-v3-turbo", "whisper", "whisper",
     "Whisper Large v3 Turbo",
     "Whisper large on Apple's MLX runtime. Fast and accurate on Apple Silicon",
     "809M", True, None, True, True, "FP16", "FP16"),
    ("whisper-large-v3", "whisper-large-v3-mlx", "whisper", "whisper",
     "Whisper Large v3",
     "The most accurate Whisper, on Apple's MLX runtime",
     "1.55B", False, None, True, True, "FP16", "FP16"),
    ("whisper-medium", "whisper-medium-mlx", "whisper", "whisper",
     "Whisper Medium",
     "Whisper medium on Apple's MLX runtime",
     "769M", False, None, True, True, "FP16", "FP16"),
    ("whisper-small", "whisper-small-mlx", "whisper", "whisper",
     "Whisper Small",
     "Whisper small on Apple's MLX runtime. Light on memory",
     "244M", False, None, True, True, "FP16", "FP16"),
    ("whisper-base", "whisper-base-mlx", "whisper", "whisper",
     "Whisper Base",
     "Whisper base on Apple's MLX runtime. Very small",
     "74M", False, None, True, True, "FP16", "FP16"),
    ("whisper-tiny", "whisper-tiny-mlx", "whisper", "whisper",
     "Whisper Tiny",
     "Whisper tiny on Apple's MLX runtime. The smallest model",
     "39M", False, None, True, True, "FP16", "FP16"),
    ("cohere-transcribe-2.0", "cohere-transcribe-2.0", "mlx_audio", "cohere_asr_v2",
     "Cohere Transcribe 2",
     "Most accurate multilingual model in 14 languages, on Apple's MLX runtime",
     "2.1B", False, COHERE_V2_LANGUAGES, False, True, "8-bit", "BF16"),
    ("cohere-transcribe-2.0-nano", "cohere-transcribe-2.0-nano", "mlx_audio", "cohere_asr_v2",
     "Cohere Transcribe 2 Nano",
     "The smaller Cohere Transcribe 2, on Apple's MLX runtime",
     "456M", False, COHERE_V2_LANGUAGES, False, True, "8-bit", "BF16"),
    ("parakeet-tdt-0.6b-v3", "parakeet-tdt-0.6b-v3", "mlx_audio", "parakeet",
     "Parakeet TDT 0.6B v3",
     "Fast and accurate, great overall multilingual pick, on Apple's MLX runtime",
     "627M", False, EUROPEAN_25, False, True, "BF16", "BF16"),
    ("parakeet-tdt-0.6b-v2", "parakeet-tdt-0.6b-v2", "mlx_audio", "parakeet",
     "Parakeet TDT 0.6B v2",
     "Excellent English-only model, on Apple's MLX runtime",
     "618M", False, ENGLISH, False, False, "BF16", "BF16"),
    ("nemotron-3.5-asr-streaming-0.6b", "nemotron-3.5-asr-streaming-0.6b", "mlx_audio", "nemotron_asr",
     "Nemotron 3.5 ASR Streaming 0.6B",
     "Fast and accurate transcription in 32 languages, on Apple's MLX runtime",
     "638M", False, NEMOTRON_35_LANGUAGES, False, True, "8-bit", "BF16"),
    ("nemotron-labs-unified-asr-0.6b", "nemotron-labs-unified-asr-0.6b", "mlx_audio", "nemotron_asr",
     "Nemotron Labs Unified ASR 0.6B",
     "Nemotron's unified speech model in 25 European languages, on Apple's MLX runtime",
     "627M", False, EUROPEAN_25, False, True, "4-bit", "BF16"),
    ("qwen3-asr-0.6b", "Qwen3-ASR-0.6B", "mlx_audio", "qwen3_asr",
     "Qwen3-ASR 0.6B",
     "Best for Chinese, Cantonese and Asian languages with English, on Apple's MLX runtime",
     "782M", False, QWEN3_ASR_LANGUAGES, False, True, "4-bit", "BF16"),
    ("qwen3-asr-1.7b", "Qwen3-ASR-1.7B", "mlx_audio", "qwen3_asr",
     "Qwen3-ASR 1.7B",
     "Top accuracy across 30 languages, on Apple's MLX runtime",
     "2.0B", False, QWEN3_ASR_LANGUAGES, False, True, "4-bit", "BF16"),
    ("granite-4.0-1b-speech", "granite-4.0-1b-speech", "mlx_audio", "granite_speech",
     "Granite Speech 4.0 1B",
     "IBM's Granite Speech in 6 languages, on Apple's MLX runtime",
     "2.3B", False, GRANITE_SPEECH_LANGUAGES, False, False, "4-bit", "BF16"),
    ("granite-speech-4.1-2b-nar", "granite-speech-4.1-2b-nar-mlx", "mlx_audio", "granite_speech_nar",
     "Granite Speech 4.1 2B NAR",
     "IBM's Granite Speech 4.1 NAR in 5 European languages, on Apple's MLX runtime",
     "2.3B", False, GRANITE_NAR_LANGUAGES, False, False, "5-bit", "BF16"),
    ("sensevoice-small", "SenseVoiceSmall", "mlx_audio", "sensevoice",
     "SenseVoice Small",
     "Instant Mandarin, Japanese, Korean and English, on Apple's MLX runtime",
     "234M", False, SENSEVOICE_LANGUAGES, False, True, "FP32", "FP32"),
]

# Quantization suffixes a repo name may carry after its base repo name.
QUANT_SUFFIX = re.compile(
    r"^(?:q(?P<q>\d+)|(?P<bits>\d+)(?:-?bit)|(?P<float>bf16|fp16|f16|fp32|f32))$"
)
FLOAT_LABELS = {
    "fp16": "FP16", "f16": "FP16", "bf16": "BF16", "fp32": "FP32", "f32": "FP32",
}
DTYPE_LABELS = {"bfloat16": "BF16", "float16": "FP16", "float32": "FP32"}
# Quantization modes newer than stock affine MLX (require newer hardware/MLX).
UNSUPPORTED_MODES = {"mxfp4", "mxfp8", "nvfp4", "nvfp8"}

# Files the engines never read. Skipping them keeps a download to what the
# engine actually loads.
SKIP_FILES = {".gitattributes", "README.md"}
# Some Whisper repos ship the weights twice; mlx-whisper loads
# weights.safetensors first and falls back to weights.npz, so a bare
# model.safetensors next to them is dead weight. mlx-audio repos have only
# model*.safetensors and keep it.
WEIGHT_FILES = {"weights.safetensors", "weights.npz", "model.safetensors"}

JSON_CACHE: dict[str, object] = {}


def _get(url: str) -> object:
    for attempt in range(4):
        try:
            with urllib.request.urlopen(url, timeout=60) as r:
                return json.loads(r.read())
        except Exception:
            if attempt == 3:
                raise
            time.sleep(1.5 * (attempt + 1))
    raise AssertionError("unreachable")


def repo_meta(repo: str) -> dict:
    if repo not in JSON_CACHE:
        JSON_CACHE[repo] = _get(f"https://huggingface.co/api/models/{repo}?blobs=true")
    return JSON_CACHE[repo]  # type: ignore[return-value]


def repo_config(repo: str) -> dict:
    key = f"config:{repo}"
    if key not in JSON_CACHE:
        try:
            JSON_CACHE[key] = _get(f"https://huggingface.co/{repo}/resolve/main/config.json")
        except Exception:
            JSON_CACHE[key] = {}
    return JSON_CACHE[key]  # type: ignore[return-value]


def search_community(base: str) -> list[str]:
    query = urllib.parse.urlencode({"author": "mlx-community", "search": base, "limit": 100})
    models = _get(f"https://huggingface.co/api/models?{query}")
    return [m["modelId"] for m in models]  # type: ignore[index]


def classify(config: dict) -> str | None:
    """Which MLX family a config.json describes (mirrors mlx/mod.rs)."""
    model_type = config.get("model_type")
    model_type = model_type.lower() if isinstance(model_type, str) else ""
    if model_type == "cohere_asr_v2":
        return "cohere_asr_v2"
    if model_type == "cohere_asr":
        return "cohere_asr"
    if model_type in ("parakeet", "parakeet_tdt"):
        return "parakeet"
    if model_type in ("nemotron_asr", "nemotron_asr_streaming"):
        return "nemotron_asr"
    if model_type == "qwen3_asr":
        return "qwen3_asr"
    if model_type in ("granite_speech", "granite_speech_plus"):
        return "granite_speech"
    if model_type == "granite_speech_nar":
        return "granite_speech_nar"
    if model_type == "sensevoice":
        return "sensevoice"
    if model_type == "" and ("spec_augment" in config or "rnnt_reduction" in config):
        return "parakeet"
    if model_type in ("", "whisper") and (
        "n_mels" in config or "n_audio_layer" in config
    ):
        return "whisper"
    return None


def parse_suffix(leaf: str, base: str):
    """(kind, value, priority) for a repo named base + quant suffix, else None.

    priority breaks ties between duplicate labels (e.g. `-q4` and `-4bit`
    both say 4-bit): the `-qN` spelling wins, then `-Nbit`, then the rest.
    """
    low_leaf, low_base = leaf.lower(), base.lower()
    if low_leaf == low_base:
        return ("base", None, 0)
    if not low_leaf.startswith(low_base + "-"):
        return None
    suffix = low_leaf[len(low_base) + 1 :]
    match = QUANT_SUFFIX.match(suffix)
    if not match:
        return None
    if match.group("q"):
        return ("bits", int(match.group("q")), 0)
    if match.group("bits"):
        return ("bits", int(match.group("bits")), 1)
    return ("float", FLOAT_LABELS[match.group("float")], 0)


def quant_label(config: dict, parsed, fallback_float: str, engine: str) -> str | None:
    """This repo's quantization label, or None when an engine can't load it."""
    quant = config.get("quantization") or {}
    mode = str(quant.get("mode") or "").lower()
    if mode and mode != "affine":
        return None  # mxfp4 / mxfp8 / nvfp4: not stock MLX
    bits = quant.get("bits")
    if isinstance(bits, int) and bits > 0:
        return f"{bits}-bit"
    kind, value, _ = parsed
    if kind == "bits":
        return f"{value}-bit"
    if kind == "float":
        label = value
    else:
        dtype = str(config.get("dtype") or "").lower()
        label = DTYPE_LABELS.get(dtype, fallback_float)
    # mlx-whisper runs Whisper at float16; a float32 Whisper checkpoint fails
    # at inference (audio features dtype mismatch), so FP32 isn't offered.
    if engine == "whisper" and label == "FP32":
        return None
    return label


def sort_key(quant: dict, default_label: str):
    label = quant["quant"]
    is_default = 0 if label == default_label else 1
    if label.endswith("-bit"):
        return (is_default, 0, int(label[: -len("-bit")]))
    float_rank = {"FP16": 16, "BF16": 17, "FP32": 32}
    return (is_default, 1, float_rank.get(label, 99))


def discover(base: str, engine: str, arch: str, default_float: str) -> list[dict]:
    """Every compatible quantization of the family, found on mlx-community."""
    found: dict[str, dict] = {}
    for repo in search_community(base):
        leaf = repo.split("/")[-1]
        parsed = parse_suffix(leaf, base)
        if parsed is None:
            continue
        meta = repo_meta(repo)
        names = {s["rfilename"] for s in meta.get("siblings", [])}
        if engine == "whisper":
            # mlx-whisper loads weights.safetensors or weights.npz only.
            if "weights.safetensors" not in names and "weights.npz" not in names:
                continue
        else:
            if "model.safetensors" not in names and not any(
                re.match(r"model-\d+-of-\d+\.safetensors$", n) for n in names
            ):
                continue
        config = repo_config(repo)
        if not config or classify(config) != arch:
            continue
        label = quant_label(config, parsed, default_float, engine)
        if label is None:
            continue
        priority = parsed[2]
        existing = found.get(label)
        if existing is None or priority < existing["priority"] or (
            priority == existing["priority"] and repo < existing["repo"]
        ):
            found[label] = {"quant": label, "repo": repo, "priority": priority}
    return [{"quant": q["quant"], "repo": q["repo"]} for q in found.values()]


def repo_files(repo: str) -> tuple[str, list[dict], int]:
    info = repo_meta(repo)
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
    for (
        family, base, engine, arch, name, description, parameters, recommended,
        languages, translate, detect, default_quant, default_float,
    ) in FAMILIES:
        quants = discover(base, engine, arch, default_float)
        if not quants:
            raise SystemExit(f"{family}: no loadable quantization found for {base}")
        quants.sort(key=lambda q: sort_key(q, default_quant))
        entries = []
        for quant in quants:
            revision, files, size = repo_files(quant["repo"])
            entries.append(
                {
                    "quant": quant["quant"],
                    "repository": quant["repo"],
                    "revision": revision,
                    "sizeBytes": size,
                    "files": files,
                }
            )
            print(
                f"{quant['repo']} [{quant['quant']}] @ {revision[:10]} — "
                f"{size / 1e6:.1f} MB, {len(files)} file(s)"
            )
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
