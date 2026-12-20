"""Optional OpenCode Go prompt rewriting backend with keep-alive HTTPS, SSE streaming, and CLI fallback."""
from __future__ import annotations

import http.client
import json
import os
import queue
import shutil
import ssl
import subprocess
import tempfile
import threading
import time
from pathlib import Path
from urllib.parse import urlparse

import prompt_gen as pgen
import voice_route as vroute

DEFAULT_MODEL = "opencode-go/deepseek-v4.1-flash-fast"
DEFAULT_TRANSLATE_MODEL = "opencode-go/claude-haiku-5-5"
DEFAULT_BASE_URL = "https://opencode.ai/zen/go/v1"
DEFAULT_MODES = ("clear", "expert")
DEFAULT_TIMEOUT = 10.0
DEFAULT_SESSION_ID = "ses_handy_prompt_local"

TRANSLATE_SYSTEM = (
    "Translate the following AI assistant message into clear, natural Russian.\n"
    "Rules:\n"
    "1. Preserve ALL Markdown formatting: headings, bullet/numbered lists, bold/italic, tables, blockquotes, and links ([text](url) — translate link text if English prose, NEVER alter URLs or file paths).\n"
    "2. NEVER translate or modify fenced code blocks (```...```), inline code (`...`), file paths, CLI commands, identifiers, model names, or JSON keys.\n"
    "3. Keep standard IT terms natural for Russian developers (PR, diff, API, cache, keep-alive, fallback, endpoint, worktree, etc.).\n"
    "4. Return ONLY the translated Markdown without any preamble, wrapper quotes, or commentary."
)

_NO_TOOL_GUARD = (
    "\nНЕ вызывай никаких инструментов, НЕ читай файлы и НЕ выполняй команды — "
    "верни ТОЛЬКО готовый переписанный текст."
)

_SSL_CTX = ssl.create_default_context()
_POOL = queue.LifoQueue(maxsize=4)
_POOL_KEY = None
_POOL_MAX_IDLE_S = 30.0
_last_error_local = threading.local()


def _find_opencode_bin(cfg):
    configured = (cfg or {}).get("opencode_bin")
    if configured and os.path.isfile(configured) and os.access(configured, os.X_OK):
        return configured
    home_bin = Path.home() / ".opencode" / "bin" / "opencode"
    if home_bin.is_file() and os.access(home_bin, os.X_OK):
        return str(home_bin)
    return shutil.which("opencode")


def _api_key(cfg):
    return (
        ((cfg or {}).get("opencode_api_key") or "").strip()
        or (os.environ.get("OPENCODE_API_KEY") or "").strip()
    )


def is_enabled(cfg, mode):
    if not cfg or mode not in pgen.PROMPTS:
        return False
    backend = cfg.get("prompt_backend", "local")
    if backend not in ("opencode", "hybrid"):
        return False
    modes = cfg.get("opencode_modes", DEFAULT_MODES)
    if mode not in modes:
        return False
    return bool(_api_key(cfg) or _find_opencode_bin(cfg))


def is_translate_enabled(cfg):
    if not cfg:
        return False
    backend = cfg.get("translate_backend") or cfg.get("prompt_backend", "local")
    if backend not in ("opencode", "hybrid"):
        return False
    return bool(_api_key(cfg))


def _build_messages(mode, text, cfg=None):
    msgs = [{"role": "system", "content": pgen.system_prompt(mode)}]
    if (cfg or {}).get("opencode_fewshots", False):
        for u, a in pgen.FEWSHOTS[mode]:
            msgs.append({"role": "user", "content": u})
            msgs.append({"role": "assistant", "content": a})
    label = "Voice draft (translate to English)" if mode == "en_prompt" else "Черновик"
    msgs.append({"role": "user", "content": f"{label}: {text}"})
    return msgs


def _build_cli_prompt(mode, text):
    examples = "\n\n".join(f"{u}\n-> {a}" for u, a in pgen.FEWSHOTS[mode])
    return (
        f"{pgen.system_prompt(mode)}{_NO_TOOL_GUARD}\n\n"
        f"Примеры:\n{examples}\n\n"
        f"Черновик: {text}"
    )


def _model_id_for_http(cfg, key="opencode_model", default=DEFAULT_MODEL):
    model_id = (cfg.get(key) or default).strip()
    if model_id.startswith("opencode-go/"):
        model_id = model_id[len("opencode-go/"):]
    return model_id


def _http_endpoint(cfg):
    base_url = (cfg.get("opencode_base_url") or DEFAULT_BASE_URL).rstrip("/")
    parsed = urlparse(base_url)
    host = parsed.hostname or "opencode.ai"
    port = parsed.port or (443 if parsed.scheme == "https" else 80)
    path = (parsed.path or "/zen/go/v1").rstrip("/") + "/chat/completions"
    return parsed.scheme, host, port, path


def _make_conn(scheme, host, port, timeout):
    if scheme == "https":
        return http.client.HTTPSConnection(host, port, timeout=timeout, context=_SSL_CTX)
    return http.client.HTTPConnection(host, port, timeout=timeout)


def _apply_reasoning(payload, model_id, cfg):
    reasoning = cfg.get("opencode_reasoning", "none")
    low_m = model_id.lower()
    if any(k in low_m for k in ("deepseek", "qwen", "glm")):
        if reasoning == "none":
            payload["reasoning_effort"] = "none"
            payload["chat_template_kwargs"] = {"thinking": False}
        elif reasoning:
            payload["reasoning_effort"] = reasoning


def _http_payload(mode, text, cfg, stream=False):
    model_id = _model_id_for_http(cfg)
    body = {
        "model": model_id,
        "messages": _build_messages(mode, text, cfg),
        "max_tokens": pgen.MAX_TOKENS.get(mode, 220),
        "temperature": 0.1,
        "stream": stream,
    }
    _apply_reasoning(body, model_id, cfg)
    return json.dumps(body, ensure_ascii=False).encode("utf-8")


def _acquire_conn(scheme, host, port, timeout):
    global _POOL_KEY
    conn_key = (scheme, host, port)
    if _POOL_KEY != conn_key:
        while not _POOL.empty():
            try:
                conn, _ = _POOL.get_nowait()
                conn.close()
            except Exception:
                pass
        _POOL_KEY = conn_key
    now = time.monotonic()
    while True:
        try:
            conn, returned_at = _POOL.get_nowait()
        except queue.Empty:
            return _make_conn(scheme, host, port, timeout)
        if now - returned_at <= _POOL_MAX_IDLE_S:
            conn.timeout = timeout
            return conn
        try:
            conn.close()
        except Exception:
            pass


def _release_conn(conn):
    try:
        _POOL.put_nowait((conn, time.monotonic()))
    except queue.Full:
        try:
            conn.close()
        except Exception:
            pass


def _set_last_error(reason):
    _last_error_local.reason = reason


def last_http_error():
    return getattr(_last_error_local, "reason", None)


def _set_last_finish_reason(reason):
    _last_error_local.finish_reason = reason


def last_finish_reason():
    return getattr(_last_error_local, "finish_reason", None)


def _http_headers(key, accept):
    return {
        "Authorization": f"Bearer {key}",
        "Content-Type": "application/json",
        "Accept": accept,
        "Connection": "keep-alive",
        "x-opencode-session": DEFAULT_SESSION_ID,
    }


def _call_http_messages(messages, max_tokens, cfg, cancel_event=None, temperature=0.0, timeout=None):
    """Low-level pooled keep-alive HTTP call returning raw content string or None on failure."""
    _set_last_error(None)
    _set_last_finish_reason(None)
    key = _api_key(cfg)
    if not key:
        _set_last_error("no_api_key")
        return None
    scheme, host, port, path = _http_endpoint(cfg)
    req_timeout = float(timeout) if timeout is not None else float(cfg.get("opencode_timeout") or DEFAULT_TIMEOUT)
    model_id = _model_id_for_http(cfg)
    payload = {
        "model": model_id,
        "messages": messages,
        "max_tokens": max_tokens,
        "temperature": temperature,
        "stream": False,
    }
    _apply_reasoning(payload, model_id, cfg)
    body = json.dumps(payload, ensure_ascii=False).encode("utf-8")
    headers = _http_headers(key, "application/json")

    deadline = time.monotonic() + req_timeout if timeout is not None else None
    for attempt in range(2):
        if cancel_event is not None and cancel_event.is_set():
            _set_last_error("cancelled")
            return None
        if deadline is not None:
            remaining = deadline - time.monotonic()
            if remaining <= 0:
                _set_last_error("timeout")
                return None
            attempt_timeout = remaining
        else:
            attempt_timeout = req_timeout
        conn = _acquire_conn(scheme, host, port, attempt_timeout)
        try:
            conn.request("POST", path, body=body, headers=headers)
            resp = conn.getresponse()
            raw = resp.read()
            if resp.status != 200:
                _release_conn(conn)
                snippet = raw.decode("utf-8", errors="replace").strip().replace("\n", " ")[:120]
                _set_last_error(f"http_{resp.status}" + (f": {snippet}" if snippet else ""))
                return None
            _release_conn(conn)
            data = json.loads(raw.decode("utf-8", errors="replace"))
            choices = data.get("choices") or []
            if not choices:
                _set_last_error("empty_choices")
                return None
            _set_last_finish_reason(choices[0].get("finish_reason"))
            return (choices[0].get("message") or {}).get("content") or ""
        except (http.client.HTTPException, OSError) as exc:
            try:
                conn.close()
            except Exception:
                pass
            if attempt == 1:
                _set_last_error(f"{type(exc).__name__}: {exc}")
                return None
        except Exception as exc:
            try:
                conn.close()
            except Exception:
                pass
            _set_last_error(f"{type(exc).__name__}: {exc}")
            return None
    return None


def classify_route(text, cfg, cancel_event=None):
    """Classify voice text to a route via OpenCode Go. Returns str route or None on error."""
    if not cfg or cfg.get("route_backend") != "opencode":
        _set_last_error("route_backend_disabled")
        return None
    if not _api_key(cfg):
        _set_last_error("no_api_key")
        return None
    raw = _call_http_messages(
        [
            {"role": "system", "content": vroute.SYSTEM},
            {"role": "user", "content": text},
        ],
        max_tokens=4,
        cfg=cfg,
        cancel_event=cancel_event,
    )
    if raw is None:
        return None
    digit = ""
    for ch in raw.strip():
        if ch in "01234567":
            digit = ch
            break
    if digit not in tuple("1234567"):
        return ""
    result = vroute.ROUTES[int(digit)]
    t = text.casefold().replace("ё", "е")
    if result == "poteto-mode" and vroute.readonly(t):
        return ""
    if result in ("sharpen", "reframe") and vroute.re.search(
        r"\b(?:не (?:нужно |надо )?|ничего не |без )(?:переформулир|переосмысл|улучш|перепиш|делай рефрейм)",
        t,
    ):
        return ""
    if result == "interrogate" and vroute.re.search(
        r"\bне (?:делай|проводи) (?:ревью|review|анализ)\b", t
    ):
        return ""
    return result


def translate_preview_ru_en(
    text: str,
    context_en: str | None,
    cfg: dict | None,
    cancel_event: threading.Event | None = None,
) -> str:
    """Fast side-effect-free RU->EN live dictation preview via pooled HTTP."""
    clean_text = (text or "").strip()
    if not clean_text or len(clean_text) > 2500 or "<|" in clean_text:
        return ""
    if cancel_event is not None and cancel_event.is_set():
        return ""
    max_tokens = min(160, max(48, len(clean_text.split()) * 3))
    cfg_timeout = float((cfg or {}).get("live_preview_timeout") or (cfg or {}).get("opencode_timeout") or 2.5)
    timeout = min(2.5, max(0.2, cfg_timeout))
    messages = [
        {"role": "system", "content": pgen.PROMPTS["en_prompt_live"]},
        {"role": "user", "content": pgen.format_live_input(clean_text, context_en)},
    ]
    raw = _call_http_messages(
        messages,
        max_tokens=max_tokens,
        cfg=cfg,
        cancel_event=cancel_event,
        temperature=0.0,
        timeout=timeout,
    )
    if cancel_event is not None and cancel_event.is_set():
        return ""
    return pgen._clean_output(raw) if raw else ""


def _call_http(text, mode, cfg, cancel_event=None):
    """Fast pooled keep-alive non-streaming HTTP call for direct rewrite()."""
    base_max = pgen.MAX_TOKENS.get(mode, 220)
    max_tokens = max(base_max, min(1024, len(text) * 2)) if mode == "en_prompt" else base_max
    raw = _call_http_messages(
        _build_messages(mode, text, cfg),
        max_tokens=max_tokens,
        cfg=cfg,
        cancel_event=cancel_event,
        temperature=0.1,
    )
    return pgen._clean_output(raw) if raw else ""


def _stream_http(text, mode, cfg, cancel_event=None, status=None):
    """SSE streaming HTTP call for /voice/prompt."""
    key = _api_key(cfg)
    if not key:
        return
    scheme, host, port, path = _http_endpoint(cfg)
    timeout = float(cfg.get("opencode_timeout") or DEFAULT_TIMEOUT)
    body = _http_payload(mode, text, cfg, stream=True)
    headers = _http_headers(key, "text/event-stream")

    conn = _make_conn(scheme, host, port, timeout)
    chunks = []
    emitted = ""
    finished = False
    try:
        conn.request("POST", path, body=body, headers=headers)
        resp = conn.getresponse()
        if resp.status != 200:
            resp.read()
            return
        while True:
            if cancel_event is not None and cancel_event.is_set():
                return
            raw_line = resp.readline()
            if not raw_line:
                break
            line = raw_line.decode("utf-8", errors="replace").strip()
            if not line.startswith("data:"):
                continue
            data_str = line[5:].strip()
            if data_str == "[DONE]":
                finished = True
                break
            try:
                ev = json.loads(data_str)
            except Exception:
                continue
            choices = ev.get("choices") or []
            if not choices:
                continue
            delta = (choices[0].get("delta") or {}).get("content")
            if delta:
                chunks.append(delta)
                cleaned = pgen._clean_output("".join(chunks))
                if cleaned.startswith(emitted) and len(cleaned) > len(emitted):
                    out_delta = cleaned[len(emitted):]
                    emitted = cleaned
                    yield out_delta
            if choices[0].get("finish_reason"):
                finished = True
    finally:
        try:
            conn.close()
        except Exception:
            pass

    final = pgen._clean_output("".join(chunks))
    if final and final.startswith(emitted) and len(final) > len(emitted):
        yield final[len(emitted):]
    elif final and not emitted:
        yield final

    if status is not None and finished and final and not (cancel_event is not None and cancel_event.is_set()):
        status["completed"] = True


def _run_cli(text, mode, cfg, cancel_event=None, status=None):
    oc_bin = _find_opencode_bin(cfg)
    if not oc_bin:
        return
    model_id = (cfg.get("opencode_model") or DEFAULT_MODEL).strip()
    timeout = float(cfg.get("opencode_timeout") or DEFAULT_TIMEOUT)
    prompt = _build_cli_prompt(mode, text)

    env = os.environ.copy()
    oc_dir = str(Path(oc_bin).parent)
    if oc_dir not in env.get("PATH", ""):
        env["PATH"] = f"{oc_dir}:{env.get('PATH', '/usr/bin:/bin')}"

    proc = subprocess.Popen(
        [
            oc_bin,
            "run",
            "--archived",
            "-m",
            model_id,
            "--format",
            "json",
            prompt,
        ],
        cwd=tempfile.gettempdir(),
        stdout=subprocess.PIPE,
        stderr=subprocess.DEVNULL,
        text=True,
        env=env,
    )

    deadline = time.monotonic() + timeout
    out_parts = []
    try:
        while True:
            if cancel_event is not None and cancel_event.is_set():
                proc.kill()
                return
            if time.monotonic() > deadline:
                proc.kill()
                return
            rc = proc.poll()
            if rc is not None:
                break
            time.sleep(0.03)

        stdout_data = proc.stdout.read() if proc.stdout else ""
        if proc.returncode != 0 or not stdout_data:
            return
        for line in stdout_data.splitlines():
            line = line.strip()
            if not line:
                continue
            try:
                ev = json.loads(line)
            except Exception:
                continue
            part = ev.get("part") or {}
            if part.get("type") == "text" and part.get("text"):
                out_parts.append(part["text"])
    finally:
        try:
            if proc.poll() is None:
                proc.kill()
            proc.wait(timeout=1)
        except Exception:
            pass

    final = pgen._clean_output("".join(out_parts))
    if not final:
        return
    if cancel_event is not None and cancel_event.is_set():
        return
    yield final
    if status is not None:
        status["completed"] = True


def translate_stream(text, cfg, cancel_event=None, status=None):
    """Stream Markdown-preserving English->Russian translation via OpenCode Go (opt-in only)."""
    if status is not None:
        status["completed"] = False
    text = text.strip()
    if not text or not is_translate_enabled(cfg):
        return
    key = _api_key(cfg)
    if not key:
        return
    scheme, host, port, path = _http_endpoint(cfg)
    timeout = max(25.0, float(cfg.get("opencode_timeout") or DEFAULT_TIMEOUT))
    model_id = _model_id_for_http(cfg, key="translate_model", default=DEFAULT_TRANSLATE_MODEL)
    payload = {
        "model": model_id,
        "messages": [
            {"role": "system", "content": TRANSLATE_SYSTEM},
            {"role": "user", "content": text},
        ],
        "max_tokens": min(4096, max(512, len(text) * 2)),
        "temperature": 0.1,
        "stream": True,
    }
    _apply_reasoning(payload, model_id, cfg)
    body = json.dumps(payload, ensure_ascii=False).encode("utf-8")
    headers = _http_headers(key, "text/event-stream")

    conn = _acquire_conn(scheme, host, port, timeout)
    finished = False
    yielded = False
    reusable = False
    try:
        conn.request("POST", path, body=body, headers=headers)
        resp = conn.getresponse()
        if resp.status != 200:
            resp.read()
            reusable = True
            return
        while True:
            if cancel_event is not None and cancel_event.is_set():
                return
            raw_line = resp.readline()
            if not raw_line:
                break
            line = raw_line.decode("utf-8", errors="replace").strip()
            if not line.startswith("data:"):
                continue
            data_str = line[5:].strip()
            if data_str == "[DONE]":
                finished = True
                reusable = True
                break
            try:
                ev = json.loads(data_str)
            except Exception:
                continue
            choices = ev.get("choices") or []
            if not choices:
                continue
            delta = (choices[0].get("delta") or {}).get("content")
            if delta:
                yielded = True
                yield delta
            if choices[0].get("finish_reason"):
                finished = True
    finally:
        if reusable:
            _release_conn(conn)
        else:
            try:
                conn.close()
            except Exception:
                pass

    if status is not None and finished and yielded and not (cancel_event is not None and cancel_event.is_set()):
        status["completed"] = True


def rewrite_stream(text, mode, cfg, cancel_event=None, status=None):
    """Yield text deltas from OpenCode Go (HTTP SSE if API key set, else opencode CLI)."""
    if status is not None:
        status["completed"] = False
    text = text.strip()
    if not text or len(text) > 2500 or "<|" in text or mode not in pgen.PROMPTS:
        return
    if not is_enabled(cfg, mode):
        return

    if _api_key(cfg):
        yielded_any = False
        try:
            for chunk in _stream_http(text, mode, cfg, cancel_event=cancel_event, status=status):
                yielded_any = True
                yield chunk
            if (status is not None and status.get("completed")) or yielded_any:
                return
        except Exception:
            if yielded_any or (cancel_event is not None and cancel_event.is_set()):
                return

    if cancel_event is not None and cancel_event.is_set():
        return
    yield from _run_cli(text, mode, cfg, cancel_event=cancel_event, status=status)


def rewrite(text, mode, cfg, cancel_event=None):
    text = text.strip()
    if not text or len(text) > 2500 or "<|" in text or mode not in pgen.PROMPTS:
        return ""
    if not is_enabled(cfg, mode):
        return ""
    if _api_key(cfg):
        out = _call_http(text, mode, cfg, cancel_event=cancel_event)
        if out:
            return out
        if cancel_event is not None and cancel_event.is_set():
            return ""
    st = {}
    chunks = []
    for delta in _run_cli(text, mode, cfg, cancel_event=cancel_event, status=st):
        if cancel_event is not None and cancel_event.is_set():
            return ""
        chunks.append(delta)
    if not st.get("completed"):
        return ""
    return pgen._clean_output("".join(chunks))
