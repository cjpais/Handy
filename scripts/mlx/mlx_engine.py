#!/usr/bin/env python3
"""MLX transcription sidecar for Handy.

Spawned by the Rust backend as a persistent child process, one per loaded
model:

    mlx-venv/bin/python scripts/mlx/mlx_engine.py --model <abs path to model dir>

Two MLX engines live behind this one process protocol, picked from the model's
config.json:

- ``whisper``   — Whisper-family MLX checkpoints (``n_mels`` in the config,
  ``weights.safetensors``/``weights.npz``), run through ``mlx-whisper``.
- ``mlx_audio`` — every other speech model mlx-audio can load: Cohere
  Transcribe 2 (``cohere_asr_v2``), Parakeet, Nemotron, Qwen3-ASR, Granite
  Speech, SenseVoice, Fun-ASR, Voxtral, Canary, Moonshine, … (weights in
  ``model*.safetensors``). Arguments are passed only when the model's
  ``generate(audio, ...)`` accepts them, so one adapter serves all families.

Wire protocol (all integers little-endian uint32):

    Rust -> sidecar frame:
        json_len  (4 bytes)  UTF-8 JSON command
        pcm_len   (4 bytes)  16 kHz mono float32 LE raw PCM
    sidecar -> Rust frame:
        json_len  (4 bytes)  UTF-8 JSON response

    Startup: one ready frame {"ok": true, "engine": ..., "arch": ...,
    "languages": [...], "supports_translate": ..., "supports_language_detect":
    ..., "supports_vocabulary": ..., "supports_initial_prompt": ...,
    "supports_long_form": ...} (or {"ok": false, "error": ...} and exit(1)).
    Commands: {"cmd": "transcribe", ...} and {"cmd": "shutdown"}.

fd 1 is a private protocol pipe: it is duplicated to `proto_out` first thing,
then fd 1 is pointed at stderr so no library (tqdm, tokenizers, warnings) can
ever corrupt the framing.
"""

import inspect
import json
import os
import struct
import sys
import threading
import time

# Protocol limits: anything larger is a corrupt frame, not a real request.
MAX_JSON_BYTES = 16 * 1024 * 1024
MAX_PCM_BYTES = 512 * 1024 * 1024
SAMPLE_RATE = 16000

# The languages Cohere Transcribe 2 accepts (its prompt-token whitelist plus
# "auto"; the model card lists the same 14).
COHERE_V2_LANGUAGES = [
    "ar",
    "de",
    "el",
    "en",
    "es",
    "fr",
    "it",
    "ja",
    "ko",
    "nl",
    "pl",
    "pt",
    "vi",
    "zh",
]


def _write_frame(out, payload):
    """Write one length-prefixed JSON frame, tolerating partial pipe writes."""
    body = json.dumps(payload, ensure_ascii=False, separators=(",", ":")).encode("utf-8")
    data = struct.pack("<I", len(body)) + body
    view = memoryview(data)
    while view:
        written = out.write(view)
        if written is None:  # unbuffered raw stream reports None on success
            break
        if written <= 0:
            raise BrokenPipeError("protocol pipe closed")
        view = view[written:]


def _read_exact(stream, n):
    """Read exactly n bytes; return None if the stream ends before any byte.

    Raises EOFError if the stream ends part-way through the requested bytes.
    """
    if n == 0:
        return b""
    chunks = []
    remaining = n
    while remaining > 0:
        chunk = stream.read(remaining)
        if not chunk:
            if chunks:
                raise EOFError(f"stream ended after {n - remaining} of {n} bytes")
            return None
        chunks.append(chunk)
        remaining -= len(chunk)
    return b"".join(chunks)


def _read_config(model_dir):
    with open(os.path.join(model_dir, "config.json"), "r", encoding="utf-8") as f:
        return json.load(f)


# Cohere Transcribe 2's generate() defaults its language to a fixed code; it
# takes "auto" explicitly when the caller didn't choose one.
COHERE_V2_ARCH = "cohere_asr_v2"


def _detect_backend(model_dir, config):
    """Which engine a model directory needs, or None."""
    has_whisper_weights = any(
        os.path.isfile(os.path.join(model_dir, name))
        for name in ("weights.npz", "weights.safetensors")
    )
    # mlx-whisper checkpoints carry n_mels and its own weights.* layout.
    if has_whisper_weights and "n_mels" in config:
        return "whisper"
    # Anything else with a config is handed to mlx-audio, which validates that
    # it knows the architecture (its error names the unsupported model type).
    if isinstance(config, dict) and config:
        return "mlx_audio"
    return None


def _model_type_hint(config):
    """The model_type to hand mlx-audio's loader, which needs one when a
    checkpoint's config has none (e.g. Parakeet's NeMo config) or when the
    directory is a bare HF snapshot named by its commit hash."""
    model_type = config.get("model_type")
    if isinstance(model_type, str) and model_type.strip():
        return model_type.strip()
    architectures = " ".join(str(a) for a in (config.get("architectures") or []))
    if "CohereAsrV2" in architectures:
        return "cohere_asr_v2"
    if "spec_augment" in config or "rnnt_reduction" in config:
        return "parakeet"
    return None


def _build_initial_prompt(prompt, vocabulary):
    if isinstance(prompt, str) and prompt.strip():
        return prompt
    if isinstance(vocabulary, (list, tuple)):
        terms = [str(v).strip() for v in vocabulary if str(v).strip()]
        if terms:
            return ", ".join(terms)
    return None


class WhisperBackend:
    """Whisper through mlx-whisper (the n_mels + weights checkpoints)."""

    engine = "whisper"
    arch = "whisper"

    def __init__(self, model_dir, config=None):
        import mlx.core as mx
        from mlx_whisper.tokenizer import LANGUAGES
        from mlx_whisper.transcribe import ModelHolder

        self.model_dir = model_dir
        # Same dtype mlx_whisper.transcribe picks by default (fp16), so the
        # transcribe() call below hits ModelHolder's cache instead of reloading.
        ModelHolder.get_model(model_dir, mx.float16)
        self.languages = list(LANGUAGES.keys())

    def ready_fields(self):
        return {
            "engine": self.engine,
            "arch": self.arch,
            "languages": self.languages,
            "supports_translate": True,
            "supports_language_detect": True,
            "supports_vocabulary": True,
            "supports_initial_prompt": True,
            "supports_long_form": True,
        }

    def transcribe(self, request, pcm):
        import mlx_whisper
        import numpy as np

        audio = np.frombuffer(pcm, dtype="<f4")
        if audio.size == 0:
            raise ValueError("empty audio frame (pcm_len == 0)")

        language = request.get("language")
        if language is not None and not isinstance(language, str):
            raise ValueError("language must be null or a string")
        if language == "":
            language = None

        task = request.get("task") or "transcribe"
        if task not in ("transcribe", "translate"):
            raise ValueError(f"unsupported task: {task!r}")

        kwargs = {
            "path_or_hf_repo": self.model_dir,
            # `verbose=False` still prints a tqdm bar and the detected language
            # on every call; `None` keeps the worker's stderr clean.
            "verbose": None,
            "word_timestamps": False,
            "task": task,
        }
        if language is not None:
            kwargs["language"] = language

        prompt = _build_initial_prompt(request.get("prompt"), request.get("vocabulary"))
        if prompt is not None:
            kwargs["initial_prompt"] = prompt

        temperature = request.get("temperature")
        if isinstance(temperature, (int, float)) and not isinstance(temperature, bool):
            kwargs["temperature"] = float(temperature)

        result = mlx_whisper.transcribe(audio, **kwargs)

        segments = []
        for seg in result.get("segments") or []:
            segments.append(
                {
                    "t0_ms": int(round(float(seg.get("start", 0.0)) * 1000.0)),
                    "t1_ms": int(round(float(seg.get("end", 0.0)) * 1000.0)),
                    "text": seg.get("text", ""),
                }
            )

        # mlx_whisper always reports the resolved language. Only surface it when
        # the caller asked us to auto-detect.
        detected = result.get("language") if language is None else None
        if detected is not None:
            detected = str(detected)

        return {
            "ok": True,
            "text": (result.get("text") or "").strip(),
            "language": detected,
            "segments": segments,
        }


class MlxAudioBackend:
    """Speech models through mlx-audio's unified STT runtime.

    One adapter for Cohere Transcribe, Parakeet, Nemotron, Qwen3-ASR, Granite
    Speech, SenseVoice, Fun-ASR, Voxtral, Canary, Moonshine and any other
    model mlx-audio can load. Each model's ``generate(audio, ...)`` has its
    own keyword set, so arguments are only passed when the signature accepts
    them (the same approach mlx-audio's own CLI uses).
    """

    engine = "mlx_audio"

    def __init__(self, model_dir, config):
        try:
            from mlx_audio.stt import load as load_stt
        except ImportError as exc:  # a venv from before mlx-audio was added
            raise RuntimeError(
                "mlx-audio is not installed in the MLX engine environment; "
                "run scripts/mlx/setup.sh (or re-download an MLX model in Handy)"
            ) from exc
        self.model_dir = model_dir
        self.config = config
        hint = _model_type_hint(config)
        self.arch = hint or "mlx_audio"
        self.model = load_stt(model_dir, model_type=hint) if hint else load_stt(model_dir)
        self.params = inspect.signature(self.model.generate).parameters
        # Rust's MLX family table owns the advertised language list; the
        # sidecar only reports what the generate() signature accepts.
        self.languages = []

    def ready_fields(self):
        params = self.params
        has_prompt = any(k in params for k in ("prompt", "initial_prompt"))
        return {
            "engine": self.engine,
            "arch": self.arch,
            "languages": [],
            "supports_translate": "target_lang" in params,
            "supports_language_detect": True,
            "supports_vocabulary": has_prompt or "hotwords" in params,
            "supports_initial_prompt": has_prompt,
            "supports_long_form": True,
        }

    def transcribe(self, request, pcm):
        import mlx.core as mx
        import numpy as np

        audio_np = np.frombuffer(pcm, dtype="<f4")
        if audio_np.size == 0:
            raise ValueError("empty audio frame (pcm_len == 0)")

        task = request.get("task") or "transcribe"
        if task not in ("transcribe", "translate"):
            raise ValueError(f"unsupported task: {task!r}")
        language = request.get("language") or None
        params = self.params

        can_translate = "target_lang" in params
        if task == "translate" and not can_translate:
            raise ValueError(
                f"{self.arch} does not translate; only transcription is supported"
            )

        kwargs = {}
        if can_translate:
            # Canary-style models take a source and a target language.
            source = language or "en"
            kwargs["source_lang"] = source
            kwargs["target_lang"] = "en" if task == "translate" else source
        elif "language" in params:
            if self.arch == COHERE_V2_ARCH:
                kwargs["language"] = language if language in COHERE_V2_LANGUAGES else "auto"
            elif language is not None:
                kwargs["language"] = language

        # Per-family knobs that only some signatures accept.
        if "transcript_mode" in params:
            kwargs["transcript_mode"] = "clean"
        if "word_timestamps" in params:
            kwargs["word_timestamps"] = False
        if "sample_rate" in params:
            kwargs["sample_rate"] = SAMPLE_RATE
        if "verbose" in params:
            kwargs["verbose"] = False

        temperature = request.get("temperature")
        if (
            isinstance(temperature, (int, float))
            and not isinstance(temperature, bool)
            and "temperature" in params
        ):
            kwargs["temperature"] = float(temperature)

        prompt = request.get("prompt")
        vocabulary = request.get("vocabulary")
        if isinstance(prompt, str) and prompt.strip():
            if "prompt" in params:
                kwargs["prompt"] = prompt
            elif "initial_prompt" in params:
                kwargs["initial_prompt"] = prompt
        if isinstance(vocabulary, (list, tuple)):
            terms = [str(v).strip() for v in vocabulary if str(v).strip()]
            if terms:
                if "hotwords" in params:
                    kwargs["hotwords"] = terms
                elif "initial_prompt" in params and "initial_prompt" not in kwargs:
                    kwargs["initial_prompt"] = ", ".join(terms)

        audio = mx.array(audio_np, dtype=mx.float32)
        out = self.model.generate(audio, **kwargs)
        # The model's reported language is only surfaced when we let it
        # detect one (no language request).
        return _normalize_stt_output(out, report_language=language is None)


def _seg_field(segment, *names):
    """Read the first present field of a segment (dict or object)."""
    for name in names:
        if isinstance(segment, dict):
            if name in segment:
                return segment[name]
        elif hasattr(segment, name):
            return getattr(segment, name)
    return None


def _normalize_stt_output(out, report_language=True):
    """Turn whatever generate() returned into the sidecar's response shape.

    mlx-audio models return an STTOutput (text/segments/language), a list of
    segment dicts, or a plain string; segment times are seconds from the
    start of the audio.
    """
    text = None
    segments = None
    language = None
    if isinstance(out, str):
        text = out
    elif isinstance(out, (list, tuple)):
        segments = out
    else:
        text = getattr(out, "text", None)
        segments = getattr(out, "segments", None)
        language = getattr(out, "language", None)

    normalized = []
    if segments:
        for segment in segments:
            seg_text = _seg_field(segment, "text")
            seg_text = str(seg_text).strip() if seg_text is not None else ""
            if not seg_text:
                continue
            start = _seg_field(segment, "start", "start_time") or 0.0
            end = _seg_field(segment, "end", "end_time") or 0.0
            normalized.append(
                {
                    "t0_ms": int(round(float(start) * 1000.0)),
                    "t1_ms": int(round(float(end) * 1000.0)),
                    "text": seg_text,
                }
            )

    if text is None:
        text = " ".join(seg["text"] for seg in normalized)
    text = str(text or "").strip()

    if not report_language or language in (None, "", "auto"):
        language = None
    else:
        language = str(language)

    return {"ok": True, "text": text, "language": language, "segments": normalized}


BACKENDS = {"whisper": WhisperBackend, "mlx_audio": MlxAudioBackend}


def _handle_request(backend, request, pcm):
    if not isinstance(request, dict):
        return {"ok": False, "error": "JSON frame must be an object"}
    cmd = request.get("cmd")
    if cmd == "transcribe":
        return backend.transcribe(request, pcm)
    if cmd == "shutdown":
        return {"ok": True}
    return {"ok": False, "error": f"unknown command: {cmd!r}"}


def _start_parent_watchdog(parent_pid):
    """Exit if the Rust worker disappears (SIGKILL leaves us orphaned).

    Runs on a daemon thread so the blocking stdin read is never interrupted.
    """

    def _watch():
        while True:
            time.sleep(2.0)
            gone = False
            try:
                os.kill(parent_pid, 0)
            except ProcessLookupError:
                gone = True
            except PermissionError:
                gone = False  # alive, just not ours to signal
            if os.getppid() == 1:
                gone = True
            if gone:
                os._exit(0)

    threading.Thread(target=_watch, daemon=True, name="parent-watchdog").start()


def main(argv):
    # --- Protocol fd setup must happen before any third-party import. ---
    proto_fd = os.dup(1)
    proto_out = os.fdopen(proto_fd, "wb", buffering=0)
    os.dup2(2, 1)
    sys.stdout = sys.stderr

    import argparse

    parser = argparse.ArgumentParser(
        prog="mlx_engine.py", description="Handy MLX transcription sidecar"
    )
    parser.add_argument(
        "--model", required=True, help="absolute path to a local MLX model directory"
    )
    parser.add_argument(
        "--backend",
        choices=["auto", "whisper", "mlx_audio"],
        default="auto",
        help="engine to run (default: pick from the model's config.json)",
    )
    parser.add_argument(
        "--parent-pid",
        type=int,
        default=None,
        help="pid of the Rust worker; exit when it disappears",
    )
    args = parser.parse_args(argv)

    model_dir = os.path.abspath(os.path.expanduser(args.model))

    if args.parent_pid is not None and args.parent_pid > 0:
        _start_parent_watchdog(args.parent_pid)

    # --- Ready handshake ---
    if not os.path.isdir(model_dir):
        _write_frame(
            proto_out, {"ok": False, "error": f"model directory not found: {model_dir}"}
        )
        return 1
    try:
        config = _read_config(model_dir)
        backend_name = args.backend
        if backend_name == "auto":
            backend_name = _detect_backend(model_dir, config)
        if backend_name not in BACKENDS:
            raise RuntimeError(
                "unrecognised MLX model layout: expected a Whisper checkpoint "
                "or an mlx-audio model (config.json + model*.safetensors)"
            )
        backend = BACKENDS[backend_name](model_dir, config)
    except BaseException as exc:  # noqa: BLE001 - report anything to the parent
        try:
            _write_frame(
                proto_out, {"ok": False, "error": f"{type(exc).__name__}: {exc}"}
            )
        except OSError:
            pass
        return 1

    try:
        _write_frame(proto_out, {"ok": True, **backend.ready_fields()})
    except OSError:
        return 0

    # --- Request loop ---
    stdin = sys.stdin.buffer
    try:
        while True:
            try:
                length_bytes = _read_exact(stdin, 4)
            except EOFError:
                return 1
            if length_bytes is None:
                return 0  # clean EOF between frames
            (json_len,) = struct.unpack("<I", length_bytes)
            if json_len > MAX_JSON_BYTES:
                _write_frame(
                    proto_out,
                    {"ok": False, "error": f"json frame too large: {json_len} bytes"},
                )
                return 1

            try:
                json_bytes = _read_exact(stdin, json_len)
            except EOFError:
                return 1
            if json_bytes is None:
                return 1 if json_len else 0

            # Always consume the PCM part so a bad JSON frame cannot desync us.
            try:
                pcm_len_bytes = _read_exact(stdin, 4)
                if pcm_len_bytes is None:
                    return 1
                (pcm_len,) = struct.unpack("<I", pcm_len_bytes)
                if pcm_len > MAX_PCM_BYTES:
                    _write_frame(
                        proto_out,
                        {"ok": False, "error": f"pcm frame too large: {pcm_len} bytes"},
                    )
                    return 1
                pcm = b"" if pcm_len == 0 else _read_exact(stdin, pcm_len)
            except EOFError:
                return 1
            if pcm is None:
                return 1

            try:
                request = json.loads(json_bytes.decode("utf-8"))
            except Exception as exc:  # noqa: BLE001
                _write_frame(
                    proto_out, {"ok": False, "error": f"malformed JSON frame: {exc}"}
                )
                continue

            if isinstance(request, dict) and request.get("cmd") == "shutdown":
                _write_frame(proto_out, {"ok": True})
                return 0

            try:
                response = _handle_request(backend, request, pcm)
            except BaseException as exc:  # noqa: BLE001 - keep serving
                response = {"ok": False, "error": f"{type(exc).__name__}: {exc}"}

            _write_frame(proto_out, response)
    except BrokenPipeError:
        return 0
    except KeyboardInterrupt:
        return 0


if __name__ == "__main__":
    try:
        sys.exit(main(sys.argv[1:]))
    except SystemExit:
        raise
    except BaseException as exc:  # last-resort: never die silently mid-protocol
        print(f"mlx_engine fatal: {type(exc).__name__}: {exc}", file=sys.stderr)
        sys.exit(1)
