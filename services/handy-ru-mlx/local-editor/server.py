from __future__ import annotations

import gc
import json
import os
import re
import secrets
import signal
import subprocess
import sys
import tempfile
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

base = Path(__file__).resolve().parent
if str(base) not in sys.path:
    sys.path.insert(0, str(base))
hooks_dir = base.parent / 'hooks'
if str(hooks_dir) not in sys.path:
    sys.path.append(str(hooks_dir))

from guard import checked
import evolve
import opencode_prompt as ocp
import prompt_gen as pgen
import voice_context
import voice_route as voice

try:
    import personal
except ImportError:
    personal = None

try:
    import mlx.core as mx
except ImportError:
    mx = None

if mx is not None:
    try:
        _info = mx.device_info()
        if _info.get('max_recommended_working_set_size'):
            mx.set_wired_limit(_info['max_recommended_working_set_size'])
    except Exception:
        pass
    try:
        mx.set_cache_limit(512 * 1024 ** 2)
    except Exception:
        pass

DEFAULT_MODEL = 'Qwen3-4B-Instruct-2507-4bit'
DEFAULT_PORT = 61966

cfg = {}
model = DEFAULT_MODEL
secret = ''
models = (DEFAULT_MODEL, 'Qwen2.5-1.5B-Instruct-4bit')
IDLE_UNLOAD_SECONDS = 300

_NEEDS_EDIT = re.compile(r'(?i)(?:\b(?:ну|типа|короче|как бы|э+м*|ммм+|хм+)\b|\b([а-яёa-z]{2,})\s*,?\s+\1\b)')
_HAS_CYRILLIC = re.compile(r'[А-Яа-яЁё]')
_EN_FILLER = re.compile(r'(?i)\b(?:uh+m*|um+|hmm+)\b')
_LEADING_SEP = re.compile(r'^[\s,:;—–-]+')
_SKIP_CMD = re.compile(r'(?:^[/$@]|без (?:скилл|pstack)|не используй (?:скилл|pstack))')
_STRIP_TRIGGER_ROUTES = frozenset({
    'poteto-mode', 'interrogate', 'reflect', 'reframe', 'sharpen',
    'swarm', 'arena', 'figure-it-out', 'automate-me', 'recall',
    'ketchup', 'unslop', 'tdd', 'architect',
})
_HANDY_CTX_RE = re.compile(
    r'^\s*<context>\s*(.*?)\s*</context>\s*<transcription>\s*(.*?)\s*</transcription>\s*$',
    re.DOTALL,
)

_EDIT_CACHE_PATH = base / 'edit_cache.json'
_EDIT_CACHE_MAX = 256
_EDIT_CACHE_MAX_LEN = 240
_ORIGINALS_PATH = base / 'originals.json'
_ORIGINALS_MAX = 500
_ASR_HINTS_PATH = base / 'asr_hints.json'
_SERVER_LOG_PATH = base / 'server.log'
_SERVER_LOG_MAX_BYTES = 256 * 1024

_log_lock = threading.Lock()
_mlock = threading.Lock()
_pcache_lock = threading.Lock()
_preroute_lock = threading.Lock()
_preview_lock = threading.Lock()
_tcache_lock = threading.Lock()
_ecache_lock = threading.Lock()
_ecache_save_lock = threading.Lock()
_originals_lock = threading.Lock()
_originals_save_lock = threading.Lock()
_asr_hints_lock = threading.Lock()

_preroute_timer = None
_preroute_cancel = None
_preroute_ev = None
_preroute_digest = None
_preview_cancel: threading.Event | None = None

_session_token = secrets.token_hex(32)
_session_path = None
_prompt_cache = {}
_translate_cache = {}
_edit_cache = {}
_originals_map = {}
_asr_hints_cache = []
_asr_hints_mtime = 0.0
_bg_key = None
_bg_cancel = None
_bg_done = None

engine = None
loaded = None
last = 0.0

_BUNDLE_ID_RE = re.compile(r'bundleID\s*=\s*"([^"]+)"')
_bundle_id_cache = ('', 0.0)
_BUNDLE_ID_TTL_S = 1.5


def _slog(msg):
    if not cfg.get('server_log_enabled', False):
        return
    ts = time.strftime('%Y-%m-%d %H:%M:%S')
    try:
        with _log_lock:
            if _SERVER_LOG_PATH.exists() and _SERVER_LOG_PATH.stat().st_size > _SERVER_LOG_MAX_BYTES:
                old = _SERVER_LOG_PATH.read_bytes()[-(_SERVER_LOG_MAX_BYTES // 2):]
                _SERVER_LOG_PATH.write_bytes(old)
            with _SERVER_LOG_PATH.open('a', encoding='utf-8') as f:
                f.write(f'[{ts}] {msg}\n')
    except OSError:
        pass


def _detect_direct_pstack(text):
    t = text.strip()
    if not t:
        return '', t
    low = t.casefold().replace('ё', 'е')
    if _SKIP_CMD.search(low):
        return '', t
    for route, pat in voice.DIRECT:
        m = re.search(pat, low)
        if m:
            rest = t
            if (
                route in _STRIP_TRIGGER_ROUTES
                and m.start() <= 14
                and re.fullmatch(r'[\s,]*(?:давай|включи|запусти|через|по|используй)?[\s,]*', low[:m.start()])
            ):
                candidate = _LEADING_SEP.sub('', t[m.end():]).strip()
                if candidate or len(low.split()) <= 3:
                    rest = candidate
            return route, rest
    return '', t


def _clear_session_file():
    if not _session_path:
        return
    try:
        _session_path.unlink(missing_ok=True)
    except OSError:
        pass


def ensure_session_file(force=False):
    if not _session_path:
        return
    tmp_name = None
    try:
        if not _session_path.parent.exists():
            return
        if not force and _session_path.exists():
            return
        with tempfile.NamedTemporaryFile(mode='w', dir=_session_path.parent, delete=False) as tmp:
            tmp_name = tmp.name
            json.dump(dict(token=_session_token), tmp)
        os.chmod(tmp_name, 0o600)
        os.replace(tmp_name, _session_path)
        tmp_name = None
    except OSError:
        if tmp_name:
            try:
                os.unlink(tmp_name)
            except OSError:
                pass


def _ensure_loaded_locked(name):
    global engine, loaded, last
    if loaded != name or engine is None:
        _release_locked()
        if mx is None:
            raise RuntimeError('mlx_unavailable')
        from fastcore import Editor
        _slog(f'mlx load {name}')
        engine = Editor(base / name)
        loaded = name
    last = time.monotonic()
    return engine


def _release_locked():
    global engine, loaded
    if loaded is not None:
        _slog(f'mlx unload {loaded}')
    engine = None
    loaded = None
    with _pcache_lock:
        _prompt_cache.clear()
    gc.collect()
    if mx is not None:
        mx.clear_cache()


def _tcache_put(key, value):
    with _tcache_lock:
        if key in _translate_cache:
            _translate_cache.pop(key)
        elif len(_translate_cache) >= 32:
            _translate_cache.pop(next(iter(_translate_cache)))
        _translate_cache[key] = value


def _ecache_norm(mode, text):
    if mode in ('en_prompt', 'clear') and re.search(r'\bш[её]пот', text, re.I):
        mode += ':whisper-v2'
    return mode + '\x00' + ' '.join(text.strip().casefold().split())


def _ecache_load():
    if not cfg.get('persist_cache', False):
        return
    try:
        if not _EDIT_CACHE_PATH.exists():
            return
        data = json.loads(_EDIT_CACHE_PATH.read_text(encoding='utf-8'))
        if isinstance(data, dict):
            with _ecache_lock:
                for k, v in list(data.items())[-_EDIT_CACHE_MAX:]:
                    if isinstance(k, str) and isinstance(v, str) and v:
                        _edit_cache[k] = v
    except Exception:
        pass


def _ecache_save_snapshot(snapshot):
    if not cfg.get('persist_cache', False):
        return

    def _write():
        tmp_name = None
        with _ecache_save_lock:
            try:
                with tempfile.NamedTemporaryFile(mode='w', encoding='utf-8', dir=_EDIT_CACHE_PATH.parent, delete=False) as tmp:
                    tmp_name = tmp.name
                    json.dump(snapshot, tmp, ensure_ascii=False)
                os.chmod(tmp_name, 0o600)
                os.replace(tmp_name, _EDIT_CACHE_PATH)
                tmp_name = None
            except OSError:
                if tmp_name:
                    try:
                        os.unlink(tmp_name)
                    except OSError:
                        pass

    threading.Thread(target=_write, daemon=True).start()


def _ecache_get(mode, text):
    if len(text) > _EDIT_CACHE_MAX_LEN:
        return None
    key = _ecache_norm(mode, text)
    with _ecache_lock:
        val = _edit_cache.get(key)
        if val is not None:
            _edit_cache.pop(key)
            _edit_cache[key] = val
        return val


def _ecache_put(mode, text, value):
    if not value or len(text) > _EDIT_CACHE_MAX_LEN:
        return
    key = _ecache_norm(mode, text)
    with _ecache_lock:
        if key in _edit_cache:
            _edit_cache.pop(key)
        elif len(_edit_cache) >= _EDIT_CACHE_MAX:
            _edit_cache.pop(next(iter(_edit_cache)))
        _edit_cache[key] = value
        snapshot = dict(_edit_cache)
    _ecache_save_snapshot(snapshot)


def _originals_norm(text):
    return ' '.join(text.strip().casefold().split())


def _originals_save_snapshot(snapshot):
    if not cfg.get('persist_cache', False):
        return

    def _write():
        tmp_name = None
        with _originals_save_lock:
            try:
                with tempfile.NamedTemporaryFile(mode='w', encoding='utf-8', dir=_ORIGINALS_PATH.parent, delete=False) as tmp:
                    tmp_name = tmp.name
                    json.dump(snapshot, tmp, ensure_ascii=False)
                os.chmod(tmp_name, 0o600)
                os.replace(tmp_name, _ORIGINALS_PATH)
                tmp_name = None
            except OSError:
                if tmp_name:
                    try:
                        os.unlink(tmp_name)
                    except OSError:
                        pass

    threading.Thread(target=_write, daemon=True).start()


def _originals_load():
    if not cfg.get('persist_cache', False):
        return
    try:
        data = json.loads(_ORIGINALS_PATH.read_text(encoding='utf-8'))
        if isinstance(data, dict):
            for k, v in data.items():
                if isinstance(k, str) and isinstance(v, str) and v.strip():
                    if len(k) == 64 and all(c in '0123456789abcdef' for c in k):
                        continue
                    _originals_map[_originals_norm(k)] = v
    except Exception:
        pass
    for k, v in _edit_cache.items():
        if isinstance(k, str) and k.startswith('en_prompt\x00') and isinstance(v, str) and v.strip():
            raw_ru = k.split('\x00', 1)[1].strip()
            if raw_ru and _HAS_CYRILLIC.search(raw_ru):
                _originals_map.setdefault(_originals_norm(v), raw_ru)


def _originals_put(translated_text, original_text):
    orig = original_text.strip()
    norm_en = _originals_norm(translated_text)
    if not norm_en or not orig or not _HAS_CYRILLIC.search(orig):
        return
    with _originals_lock:
        if norm_en in _originals_map:
            _originals_map.pop(norm_en)
        elif len(_originals_map) >= _ORIGINALS_MAX:
            _originals_map.pop(next(iter(_originals_map)))
        _originals_map[norm_en] = orig
        snapshot = dict(_originals_map)
    _originals_save_snapshot(snapshot)


def _originals_get(text):
    norm_text = _originals_norm(text)
    if not norm_text:
        return ''
    with _originals_lock:
        exact = _originals_map.get(norm_text)
        if exact:
            return exact
        items = sorted(
            ((k, v) for k, v in _originals_map.items() if len(k) >= 6),
            key=lambda kv: len(kv[0]),
            reverse=True,
        )
    matched = []
    used = [False] * len(norm_text)
    for en_key, ru_val in items:
        start = 0
        while True:
            idx = norm_text.find(en_key, start)
            if idx == -1:
                break
            end = idx + len(en_key)
            if not any(used[idx:end]):
                for i in range(idx, end):
                    used[i] = True
                matched.append((idx, ru_val))
            start = end
    if not matched:
        return ''
    matched.sort(key=lambda pair: pair[0])
    return ' '.join(ru for _, ru in matched)


def _load_asr_hints():
    global _asr_hints_cache, _asr_hints_mtime
    try:
        st = _ASR_HINTS_PATH.stat()
    except OSError:
        return []
    with _asr_hints_lock:
        if st.st_mtime == _asr_hints_mtime and _asr_hints_cache:
            return _asr_hints_cache
        parsed = []
        try:
            data = json.loads(_ASR_HINTS_PATH.read_text(encoding='utf-8'))
            for item in data.get('hints', []):
                if not isinstance(item, dict):
                    continue
                heard_raw = item.get('heard', '')
                means_raw = item.get('means', '')
                if not isinstance(heard_raw, str) or not isinstance(means_raw, str):
                    continue
                heard_terms = [t.strip().casefold() for t in heard_raw.split('/') if t.strip()]
                means_terms = [t.strip() for t in means_raw.split('/') if t.strip()]
                primary = means_terms[0] if means_terms else means_raw.strip()
                if not heard_terms or not primary:
                    continue
                parsed.append((heard_terms, means_terms, primary))
        except Exception:
            return _asr_hints_cache
        _asr_hints_cache = parsed
        _asr_hints_mtime = st.st_mtime
        return _asr_hints_cache


def _asr_hint_matches(original_ru, english_text):
    if not original_ru or not english_text:
        return []
    ru_low = original_ru.casefold()
    en_low = english_text.casefold()
    matches = []
    seen = set()
    for heard_terms, means_terms, primary in _load_asr_hints():
        matched_heard = None
        for term in heard_terms:
            if len(term) < 2:
                continue
            if re.search(r'(?<!\w)' + re.escape(term) + r'(?!\w)', ru_low):
                matched_heard = term
                break
        if not matched_heard:
            continue
        matched_means = None
        for m in means_terms:
            core = re.sub(r'\s+skill$', '', m.strip(), flags=re.IGNORECASE).strip()
            if core and len(core) >= 2 and core.casefold() in en_low:
                matched_means = core
                break
        if not matched_means:
            continue
        key = (matched_heard, matched_means.casefold())
        if key in seen:
            continue
        seen.add(key)
        matches.append({'heard': matched_heard, 'means': matched_means})
        if len(matches) >= 6:
            break
    return matches


def _cache_put(key, value):
    with _pcache_lock:
        if key in _prompt_cache:
            _prompt_cache.pop(key)
        elif len(_prompt_cache) >= 8:
            _prompt_cache.pop(next(iter(_prompt_cache)))
        _prompt_cache[key] = value


def cancel_bg_prompt(except_key=None):
    with _pcache_lock:
        if _bg_cancel is not None and (except_key is None or _bg_key != except_key):
            _bg_cancel.set()


def schedule_bg_prompt(text, mode='clear'):
    global _bg_key, _bg_cancel, _bg_done
    if not cfg.get('bg_prompt_enabled', False):
        return
    t = text.strip()
    if not t or len(t) < 12 or len(t) > 1800 or '<|' in t or t[0] in '/$@':
        return
    key = (mode, t)
    with _pcache_lock:
        if key in _prompt_cache:
            return
        if _bg_key == key and _bg_done is not None and not _bg_done.is_set() and _bg_cancel is not None and not _bg_cancel.is_set():
            return
        if _bg_cancel is not None:
            _bg_cancel.set()
        cancel_ev = threading.Event()
        done_ev = threading.Event()
        _bg_key = key
        _bg_cancel = cancel_ev
        _bg_done = done_ev

    def worker():
        global last
        res = ''
        try:
            if not cancel_ev.is_set():
                if ocp.is_enabled(cfg, mode):
                    res = ocp.rewrite(t, mode, cfg, cancel_event=cancel_ev)
                if not res and not cancel_ev.is_set():
                    with _mlock:
                        if not cancel_ev.is_set():
                            eng = _ensure_loaded_locked(model)
                            res = pgen.rewrite(t, mode, eng, cancel_event=cancel_ev)
                            last = time.monotonic()
        except Exception:
            res = ''
        if res:
            _cache_put(key, res)
        done_ev.set()

    threading.Thread(target=worker, daemon=True).start()


def already_clean(s):
    t = s.strip()
    if not t or _NEEDS_EDIT.search(t):
        return False
    if t[0].islower():
        return False
    words = t.split()
    return len(words) <= 3 and t[-1] in '.!?'


def _frontmost_bundle_id():
    global _bundle_id_cache
    now = time.monotonic()
    if now - _bundle_id_cache[1] < _BUNDLE_ID_TTL_S:
        return _bundle_id_cache[0]
    try:
        front = subprocess.check_output(['/usr/bin/lsappinfo', 'front'], text=True, timeout=0.5).strip()
        if not front:
            _bundle_id_cache = ('', now)
            return ''
        info = subprocess.check_output(['/usr/bin/lsappinfo', 'info', '-only', 'bundleid', front], text=True, timeout=0.5)
        m = _BUNDLE_ID_RE.search(info)
        bid = m.group(1).strip() if m else ''
        _bundle_id_cache = (bid, now)
        return bid
    except Exception:
        return ''


def _should_preroute():
    if voice.ticket_path is None and not cfg.get('preroute_without_ticket', False):
        return False
    if not cfg.get('preroute_only_t3', True):
        return True
    target_bid = (cfg.get('t3_bundle_id') or 'com.t3tools.t3code').lower()
    return _frontmost_bundle_id().lower() == target_bid


def _resolve_post_process_mode():
    default_mode = cfg.get('post_process_mode', 'clear')
    if default_mode in pgen.DRAFT_MODES or default_mode == 'en_prompt_live' or default_mode not in pgen.PROMPTS:
        default_mode = 'clear'
    app_modes = cfg.get('post_process_app_modes')
    if isinstance(app_modes, dict) and app_modes:
        bid = _frontmost_bundle_id().lower()
        if bid:
            for k, v in app_modes.items():
                if (
                    isinstance(k, str)
                    and k.lower() == bid
                    and v not in pgen.DRAFT_MODES
                    and v != 'en_prompt_live'
                    and v in pgen.PROMPTS
                ):
                    return v
    return default_mode


def _notify_original_async(text):
    if not cfg.get('notify_original_on_translate', False):
        return
    snippet = ' '.join(text.split())[:180]
    if not snippet:
        return

    def _run():
        try:
            subprocess.run(
                [
                    'osascript',
                    '-e',
                    'on run argv',
                    '-e',
                    'display notification (item 1 of argv) with title "Handy (RU -> EN)"',
                    '-e',
                    'end run',
                    snippet,
                ],
                stdout=subprocess.DEVNULL,
                stderr=subprocess.DEVNULL,
                timeout=2,
            )
        except Exception as exc:
            _slog(f'notify_original error: {type(exc).__name__}')

    threading.Thread(target=_run, daemon=True).start()


def _split_handy_context(raw):
    m = _HANDY_CTX_RE.match(raw)
    if not m:
        return None, raw
    ctx = ' '.join(m.group(1).split())[:300]
    return (ctx or None), m.group(2).strip()


def _apply_personal(s):
    if personal is None:
        return s, []
    return personal.apply(s)


def edit(s: str, name: str, pp_mode: str = 'clear', timings: dict[str, float] | None = None) -> str:
    """Time local correction and rewriting separately, including cache hits."""
    if timings is None:
        timings = {}
    ctx, s = _split_handy_context(s)
    if not s.strip() or len(s) > 1800 or '<|' in s or '```' in s:
        return s
    started = time.monotonic()
    s, hits = _apply_personal(s)
    timings['correctionMs'] = voice_context.elapsed(started)
    cancel_bg_prompt()
    started = time.monotonic()
    result = _rewrite(s, name, pp_mode, ctx, hits, timings)
    if 'translationMs' not in timings:
        timings['correctionMs'] += voice_context.elapsed(started)
    return result


def _rewrite(
    s: str,
    name: str,
    pp_mode: str,
    ctx: str | None,
    hits: object,
    timings: dict[str, float],
) -> str:
    """Rewrite a corrected transcript, distinguishing translation from MLX fallback."""
    global last
    cmd_prefix = ''
    if pp_mode == 'en_prompt' and cfg.get('direct_slash_commands', False):
        route, rest = _detect_direct_pstack(s)
        if route:
            cmd_prefix = '/' + route
            s = rest
            if not s:
                last = time.monotonic()
                return cmd_prefix
    if pp_mode == 'en_prompt' and not _HAS_CYRILLIC.search(s) and not _EN_FILLER.search(s) and len(s.split()) <= 12:
        last = time.monotonic()
        res = s.strip()
        return f'{cmd_prefix} {res}' if cmd_prefix else res
    started = time.monotonic()
    cached = _ecache_get(pp_mode, s)
    if cached is not None:
        last = time.monotonic()
        final_out = f'{cmd_prefix} {cached}' if cmd_prefix and not cached.startswith(cmd_prefix) else cached
        if pp_mode == 'en_prompt':
            timings['translationMs'] = voice_context.elapsed(started)
            _originals_put(final_out, s)
            _notify_original_async(s)
        return final_out
    if cfg.get('post_process_backend', 'local') == 'opencode' and ocp.is_enabled(cfg, pp_mode):
        try:
            ocp_input = f'[Context: {ctx}]\n{s}' if ctx else s
            out = ocp.rewrite(ocp_input, pp_mode, cfg)
            if out:
                final_out = f'{cmd_prefix} {out}' if cmd_prefix and not out.startswith(cmd_prefix) else out
                if ocp.last_finish_reason() != 'length':
                    _ecache_put(pp_mode, s, out)
                evolve.record(s, out, cfg)
                if pp_mode == 'en_prompt':
                    timings['translationMs'] = voice_context.elapsed(started)
                    _originals_put(final_out, s)
                    _notify_original_async(s)
                return final_out
        except Exception as exc:
            _slog(f'edit opencode error ({pp_mode}): {type(exc).__name__}')
    if already_clean(s):
        last = time.monotonic()
        return f'{cmd_prefix} {s}' if cmd_prefix else s
    with _mlock:
        eng = _ensure_loaded_locked(name)
        try:
            res = checked(s, eng.raw(s, hits))
            return f'{cmd_prefix} {res}' if cmd_prefix else res
        finally:
            last = time.monotonic()


def cancel_live_preview() -> None:
    """Cancel any in-flight live preview translation."""
    global _preview_cancel
    with _preview_lock:
        ev = _preview_cancel
        _preview_cancel = None
    if ev is not None:
        ev.set()


def _start_live_preview() -> threading.Event:
    """Cancel any prior live preview and register a fresh cancellation event."""
    global _preview_cancel
    ev = threading.Event()
    with _preview_lock:
        prev = _preview_cancel
        _preview_cancel = ev
    if prev is not None:
        prev.set()
    return ev


def _finish_live_preview(ev: threading.Event) -> None:
    """Clear the active live preview cancellation handle if it still matches."""
    global _preview_cancel
    with _preview_lock:
        if _preview_cancel is ev:
            _preview_cancel = None


def cancel_preroute():
    global _preroute_timer, _preroute_cancel, _preroute_ev, _preroute_digest
    with _preroute_lock:
        t = _preroute_timer
        c = _preroute_cancel
        ev = _preroute_ev
        d = _preroute_digest
        _preroute_timer = None
        _preroute_cancel = None
        _preroute_ev = None
        _preroute_digest = None
    if t is not None:
        t.cancel()
    if c is not None:
        c.set()
    if ev is not None:
        voice.finish_preroute(d, ev, None)


def schedule_preroute(reg, delay=0.0):
    global _preroute_timer, _preroute_cancel, _preroute_ev, _preroute_digest
    cancel_preroute()
    if not reg:
        return
    digest, text, ev = reg
    cancel_ev = threading.Event()
    route_start = time.monotonic()
    quick = voice.quick(text)
    if quick is not None:
        voice_context.record(text, routingMs=voice_context.elapsed(route_start))
        voice.finish_preroute(digest, ev, quick)
        if delay <= 0:
            schedule_bg_prompt(text, 'clear')
        else:
            def bg_only():
                if not cancel_ev.is_set():
                    schedule_bg_prompt(text, 'clear')
            t = threading.Timer(delay, bg_only)
            t.daemon = True
            with _preroute_lock:
                _preroute_timer = t
                _preroute_cancel = cancel_ev
            t.start()
        return

    def worker():
        global last
        if cancel_ev.is_set():
            voice.finish_preroute(digest, ev, None)
            return
        result = ''
        started = time.monotonic()
        try:
            remote_res = ocp.classify_route(text, cfg, cancel_event=cancel_ev)
            if remote_res is not None:
                result = remote_res
            else:
                reason = ocp.last_http_error() or 'returned None'
                _slog(f'preroute fallback -> local MLX (opencode: {reason})')
                cancel_bg_prompt()
                with _mlock:
                    if cancel_ev.is_set():
                        voice.finish_preroute(digest, ev, None)
                        return
                    eng = _ensure_loaded_locked(model)
                    result = voice.classify(text, eng)
                    last = time.monotonic()
        except Exception as exc:
            _slog(f'preroute error: {type(exc).__name__}')
            result = ''
        if cancel_ev.is_set():
            voice.finish_preroute(digest, ev, None)
            return
        voice_context.record(text, routingMs=voice_context.elapsed(started))
        voice.finish_preroute(digest, ev, result)
        schedule_bg_prompt(text, 'clear')

    with _preroute_lock:
        _preroute_cancel = cancel_ev
        _preroute_ev = ev
        _preroute_digest = digest
        if delay > 0:
            t = threading.Timer(delay, worker)
            t.daemon = True
            _preroute_timer = t
            t.start()
        else:
            threading.Thread(target=worker, daemon=True).start()


def _read_exact(rfile, size):
    buf = bytearray()
    while len(buf) < size:
        chunk = rfile.read(size - len(buf))
        if not chunk:
            return None
        buf.extend(chunk)
    return bytes(buf)


class Handler(BaseHTTPRequestHandler):
    protocol_version = 'HTTP/1.1'

    def log_message(self, *args):
        pass

    def setup(self):
        super().setup()
        self.connection.settimeout(15)

    def _expected_host(self):
        return '127.0.0.1:' + str(self.server.server_port)

    def reply(self, data, status=200, cors=False):
        body = json.dumps(data, ensure_ascii=False).encode()
        self.send_response(status)
        if cors:
            self.send_header('Access-Control-Allow-Origin', voice.ORIGIN)
        self.send_header('Cache-Control', 'no-store')
        self.send_header('Content-Type', 'application/json; charset=utf-8')
        self.send_header('Content-Length', str(len(body)))
        self.send_header('Connection', 'close')
        self.end_headers()
        self.wfile.write(body)

    def send_empty(self, status=204):
        self.send_response(status)
        self.send_header('Cache-Control', 'no-store')
        self.send_header('Connection', 'close')
        self.end_headers()

    def send_text(self, text):
        body = text.encode('utf-8')
        self.send_response(200)
        self.send_header('Access-Control-Allow-Origin', voice.ORIGIN)
        self.send_header('Cache-Control', 'no-store')
        self.send_header('Content-Type', 'text/plain; charset=utf-8')
        self.send_header('Content-Length', str(len(body)))
        self.send_header('Connection', 'close')
        self.end_headers()
        self.wfile.write(body)

    def auth(self):
        if self.headers.get('Origin') or not secret or not secrets.compare_digest(
            self.headers.get('Authorization', '').encode('utf-8'),
            ('Bearer ' + secret).encode('utf-8'),
        ):
            self.reply({}, 401)
            return False
        return True

    def _parse_len(self):
        try:
            return int(self.headers.get('Content-Length', '0'))
        except ValueError:
            return -1

    def do_GET(self):
        if not self.auth():
            return
        if self.path == '/status':
            return self.reply(dict(
                active=loaded,
                prompt_backend=cfg.get('prompt_backend', 'local'),
                post_process_backend=cfg.get('post_process_backend', 'local'),
                opencode_model=cfg.get('opencode_model', ocp.DEFAULT_MODEL),
                mlx_bytes=mx.get_active_memory() if mx is not None else 0,
                cache_bytes=mx.get_cache_memory() if mx is not None else 0,
                ticket_enabled=voice.ticket_path is not None,
            ))
        self.reply({
            'object': 'list',
            'data': [{'id': m, 'object': 'model', 'owned_by': 'local'} for m in dict.fromkeys(models)],
        })

    def do_POST(self):
        global last
        received = time.monotonic()

        if self.path == '/memory/event':
            if not self.auth():
                return
            size = self._parse_len()
            if not 0 < size <= 16384:
                return self.reply({}, 400)
            try:
                event = json.loads(_read_exact(self.rfile, size) or b'')
            except (ValueError, UnicodeError):
                return self.reply({}, 400)
            if personal is None or not hasattr(personal, 'metrics'):
                return self.reply({}, 503)
            if event == {'clear': True}:
                return self.reply({'event': personal.metrics.exchange(event)})
            if (not isinstance(event, dict) or not isinstance(event.get('digest'), str)
                    or not re.fullmatch(r'[a-f0-9]{64}', event['digest'])):
                return self.reply({}, 400)
            if 'hits' in event:
                hits = event['hits']
                if (event.get('profile') not in ('general', 'code') or not isinstance(hits, list)
                        or not all(isinstance(pair, list) and len(pair) == 2
                                   and all(isinstance(word, str) for word in pair) for pair in hits)):
                    return self.reply({}, 400)
            return self.reply({'event': personal.metrics.exchange(event)})

        if self.path in ('/voice/original', '/voice/original_meta', '/voice/context'):
            origin = self.headers.get('Origin')
            size = self._parse_len()
            if self.headers.get('Host') != self._expected_host() or origin not in (None, voice.ORIGIN) or not 66 < size <= 65536:
                return self.reply({}, 403, cors=True)
            raw_bytes = _read_exact(self.rfile, size)
            if raw_bytes is None:
                return self.reply({}, 400, cors=True)
            raw = raw_bytes.decode('utf-8', errors='replace')
            parts = raw.split('\n', 1)
            if len(parts) != 2 or not secrets.compare_digest(parts[0].encode('utf-8'), _session_token.encode('ascii')):
                return self.reply({}, 403, cors=True)
            if self.path == '/voice/context':
                terms = voice_context.context(parts[1])
                if terms is None:
                    return self.reply({}, 403, cors=True)
                return self.reply({'terms': terms}, cors=True)
            text = parts[1].strip()
            orig = _originals_get(text) if text else ''
            if self.path == '/voice/original':
                return self.send_text(orig)
            hints = _asr_hint_matches(orig, text) if orig else []
            meta = {'original': orig, 'hints': hints}
            timings = voice_context.timings_for(text)
            if timings:
                meta['timings'] = timings
            return self.reply(meta, cors=True)

        if self.path == '/voice/translate':
            origin = self.headers.get('Origin')
            size = self._parse_len()
            if self.headers.get('Host') != self._expected_host() or origin not in (None, voice.ORIGIN) or not 66 < size <= 65536:
                return self.reply({}, 403, cors=True)
            raw_bytes = _read_exact(self.rfile, size)
            if raw_bytes is None:
                return self.reply({}, 400, cors=True)
            raw = raw_bytes.decode('utf-8', errors='replace')
            parts = raw.split('\n', 1)
            if len(parts) != 2 or not secrets.compare_digest(parts[0].encode('utf-8'), _session_token.encode('ascii')):
                return self.reply({}, 403, cors=True)
            text = parts[1].strip()
            if not text:
                return self.reply({}, 400, cors=True)
            started = time.monotonic()
            with _tcache_lock:
                cached = _translate_cache.get(text)
            if cached is not None:
                voice_context.record(text, translationMs=voice_context.elapsed(started))
                self.send_text(cached)
                return
            req_cancel = threading.Event()
            stream_status = {}
            chunks = []
            headers_sent = False
            try:
                for delta in ocp.translate_stream(text, cfg, cancel_event=req_cancel, status=stream_status):
                    if not delta:
                        continue
                    if not headers_sent:
                        self.send_response(200)
                        self.send_header('Access-Control-Allow-Origin', voice.ORIGIN)
                        self.send_header('Cache-Control', 'no-store')
                        self.send_header('Content-Type', 'text/plain; charset=utf-8')
                        self.send_header('Transfer-Encoding', 'chunked')
                        self.send_header('Connection', 'close')
                        self.end_headers()
                        headers_sent = True
                    chunks.append(delta)
                    data = delta.encode('utf-8')
                    try:
                        self.wfile.write(f'{len(data):x}\r\n'.encode('ascii') + data + b'\r\n')
                        self.wfile.flush()
                    except OSError:
                        req_cancel.set()
                        break
            except Exception:
                pass
            if not headers_sent:
                if not req_cancel.is_set():
                    self.reply({'error': 'upstream_unavailable'}, 502, cors=True)
                return
            try:
                self.wfile.write(b'0\r\n\r\n')
                self.wfile.flush()
            except OSError:
                pass
            if stream_status.get('completed') and not req_cancel.is_set():
                full = ''.join(chunks).strip()
                if full:
                    voice_context.record(text, translationMs=voice_context.elapsed(started))
                    _tcache_put(text, full)
            return

        if self.path == '/voice/prompt':
            origin = self.headers.get('Origin')
            size = self._parse_len()
            if self.headers.get('Host') != self._expected_host() or origin not in (None, voice.ORIGIN) or not 66 < size <= 8192:
                return self.reply({}, 403, cors=True)
            raw_bytes = _read_exact(self.rfile, size)
            if raw_bytes is None:
                return self.reply({}, 400, cors=True)
            raw = raw_bytes.decode('utf-8', errors='replace')
            parts = raw.split('\n', 2)
            if len(parts) != 3 or not secrets.compare_digest(parts[0].encode('utf-8'), _session_token.encode('ascii')) or parts[1] not in pgen.PROMPTS:
                return self.reply({}, 403, cors=True)
            mode, text = parts[1], parts[2].strip()
            if not text or len(text) > 2500 or '<|' in text:
                return self.reply({}, 400, cors=True)
            if mode in pgen.DRAFT_MODES:
                if mode == 'revise' and not pgen.valid_revision(text):
                    return self.reply({}, 400, cors=True)
                cancel_bg_prompt()
                disconnected = voice_context.ClientDisconnected(self.connection)
                with _mlock:
                    if disconnected.is_set():
                        return
                    try:
                        amended = pgen.rewrite(
                            text, mode, _ensure_loaded_locked(model), cancel_event=disconnected
                        )
                    except Exception:
                        return self.reply({}, 503, cors=True)
                    finally:
                        last = time.monotonic()
                if disconnected.is_set():
                    return
                if not amended or amended.startswith(('/', '$', '@', '<|')):
                    return self.reply({}, 422, cors=True)
                return self.send_text(amended)
            cancel_preroute()
            key = (mode, text)
            cached = None
            wait_ev = None
            with _pcache_lock:
                cached = _prompt_cache.get(key)
                if (
                    cached is None
                    and _bg_key == key
                    and _bg_done is not None
                    and not _bg_done.is_set()
                    and (_bg_cancel is None or not _bg_cancel.is_set())
                ):
                    wait_ev = _bg_done
            if cached is not None:
                self.send_text(cached)
                if mode == 'clear':
                    schedule_bg_prompt(text, 'expert')
                return
            use_opencode = ocp.is_enabled(cfg, mode)
            if wait_ev is not None:
                wait_timeout = 8.0 if use_opencode else 0.35
                if wait_ev.wait(timeout=wait_timeout):
                    with _pcache_lock:
                        cached = _prompt_cache.get(key)
                    if cached:
                        self.send_text(cached)
                        if mode == 'clear':
                            schedule_bg_prompt(text, 'expert')
                        return
            cancel_bg_prompt()
            chunks = []
            req_cancel = threading.Event()
            stream_status = {}
            headers_sent = False

            def _send_chunked_headers():
                nonlocal headers_sent
                if headers_sent:
                    return
                self.send_response(200)
                self.send_header('Access-Control-Allow-Origin', voice.ORIGIN)
                self.send_header('Cache-Control', 'no-store')
                self.send_header('Content-Type', 'text/plain; charset=utf-8')
                self.send_header('Transfer-Encoding', 'chunked')
                self.send_header('Connection', 'close')
                self.end_headers()
                headers_sent = True

            def _write_delta(delta):
                chunks.append(delta)
                data = delta.encode('utf-8')
                try:
                    self.wfile.write(f'{len(data):x}\r\n'.encode('ascii') + data + b'\r\n')
                    self.wfile.flush()
                    return True
                except OSError:
                    req_cancel.set()
                    return False

            if use_opencode:
                _send_chunked_headers()
                try:
                    for delta in ocp.rewrite_stream(text, mode, cfg, cancel_event=req_cancel, status=stream_status):
                        if not _write_delta(delta):
                            break
                except Exception:
                    pass

            if not chunks and not req_cancel.is_set():
                with _mlock:
                    try:
                        eng = _ensure_loaded_locked(model)
                    except Exception:
                        if not headers_sent:
                            return self.reply({}, 503, cors=True)
                        eng = None
                    if eng is not None:
                        _send_chunked_headers()
                        try:
                            for delta in pgen.rewrite_stream(text, mode, eng, cancel_event=req_cancel, status=stream_status):
                                if not _write_delta(delta):
                                    break
                        finally:
                            last = time.monotonic()
            if headers_sent:
                try:
                    self.wfile.write(b'0\r\n\r\n')
                    self.wfile.flush()
                except OSError:
                    pass
            if stream_status.get('completed') and not req_cancel.is_set():
                full = pgen._clean_output(''.join(chunks))
                if full:
                    _cache_put(key, full)
                    if mode == 'clear':
                        schedule_bg_prompt(text, 'expert')
            return

        if self.path == '/voice/route':
            origin = self.headers.get('Origin')
            size = self._parse_len()
            if self.headers.get('Host') != self._expected_host() or origin not in (None, voice.ORIGIN) or size != 128:
                return self.reply({}, 403, cors=True)
            raw_bytes = _read_exact(self.rfile, 128)
            if raw_bytes is None:
                return self.reply({}, 400, cors=True)
            ticket, digest = raw_bytes[:64], raw_bytes[64:]
            if not all(i in b'0123456789abcdef' for i in digest):
                return self.reply({}, 400, cors=True)
            dhex = digest.decode('ascii')
            ok, text, ev, val = voice.take_with_ticket(ticket, dhex)
            if not ok or not text:
                return self.reply({}, 403, cors=True)

            def send_route(route: str) -> None:
                if self.headers.get('Accept') == 'application/json':
                    return self.reply({
                        'route': route,
                        'timings': voice_context.timings_for(text),
                    }, cors=True)
                return self.send_text(route)

            pre = voice.read_preroute(dhex, ev, val)
            if pre is not None:
                return send_route(pre)
            started = time.monotonic()
            res = voice.quick(text)
            if res is None:
                res = ocp.classify_route(text, cfg)
            if res is None:
                cancel_bg_prompt()
                with _mlock:
                    try:
                        eng = _ensure_loaded_locked(model)
                        res = voice.classify(text, eng)
                    except Exception:
                        res = ''
                    finally:
                        last = time.monotonic()
            voice_context.record(text, routingMs=voice_context.elapsed(started))
            return send_route(res)

        if self.path == '/voice/register':
            if not self.auth():
                return
            size = self._parse_len()
            reg = None
            raw_text = ''
            if 0 < size <= 8000:
                raw_bytes = _read_exact(self.rfile, size)
                if raw_bytes is not None:
                    raw_text = raw_bytes.decode('utf-8', errors='replace')
                    reg = voice.register(raw_text)
                    voice_context.record(raw_text, handoffMs=voice_context.elapsed(received))
            self.reply({})
            if raw_text:
                evolve.record_raw(raw_text, cfg)
            if _should_preroute():
                schedule_preroute(reg, delay=0.15)
            return

        if self.path == '/v1/live/translate-preview':
            if not self.auth():
                return
            if self.headers.get('Host') != self._expected_host():
                return self.reply({}, 403)
            size = self._parse_len()
            if not 0 < size <= 16384:
                return self.reply({}, 400)
            raw_bytes = _read_exact(self.rfile, size)
            if raw_bytes is None:
                return self.reply({}, 400)
            try:
                payload = json.loads(raw_bytes.decode('utf-8', errors='replace'))
            except Exception:
                return self.reply({}, 400)
            if not isinstance(payload, dict):
                return self.reply({}, 400)
            raw_text = payload.get('text')
            raw_ctx = payload.get('context_en', '')
            if (
                not isinstance(raw_text, str)
                or (raw_ctx is not None and not isinstance(raw_ctx, str))
                or '<|' in raw_text
                or '<|' in (raw_ctx or '')
            ):
                return self.reply({}, 400)
            if _resolve_post_process_mode() != 'en_prompt' and not cfg.get('live_preview_translate_enabled', False):
                return self.send_empty(204)
            text = _apply_personal(raw_text)[0].strip()
            if not text:
                return self.send_empty(204)
            if not _HAS_CYRILLIC.search(text):
                cancel_live_preview()
                return self.reply({'translation': text, 'backend': 'passthrough'})
            context_en = ' '.join((raw_ctx or '').split()[-15:])
            cancel_ev = _start_live_preview()
            try:
                if cfg.get('post_process_backend', 'local') == 'opencode' and ocp.is_enabled(cfg, 'en_prompt'):
                    try:
                        out = ocp.translate_preview_ru_en(text, context_en, cfg, cancel_event=cancel_ev)
                    except Exception:
                        out = ''
                    if cancel_ev.is_set():
                        return self.send_empty(204)
                    if out:
                        return self.reply({'translation': out, 'backend': 'opencode'})
                if loaded is None and cfg.get('lazy_local_model', True) and not cfg.get('live_preview_allow_cold_load', False):
                    return self.send_empty(204)
                if not _mlock.acquire(blocking=False):
                    return self.reply({}, 409)
                try:
                    if cancel_ev.is_set():
                        return self.send_empty(204)
                    if loaded is None and cfg.get('lazy_local_model', True) and not cfg.get('live_preview_allow_cold_load', False):
                        return self.send_empty(204)
                    try:
                        eng = _ensure_loaded_locked(model)
                    except Exception:
                        return self.send_empty(204)
                    live_input = pgen.format_live_input(text, context_en)
                    try:
                        out = pgen.rewrite(
                            live_input,
                            'en_prompt_live',
                            eng,
                            cancel_event=cancel_ev,
                            timeout=float(cfg.get('live_preview_mlx_timeout') or 1.8),
                        )
                    except Exception:
                        out = ''
                    finally:
                        last = time.monotonic()
                finally:
                    _mlock.release()
                if cancel_ev.is_set() or not out:
                    return self.send_empty(204)
                return self.reply({'translation': out, 'backend': 'mlx'})
            finally:
                _finish_live_preview(cancel_ev)

        if not self.auth():
            return
        cancel_live_preview()
        cancel_preroute()
        cancel_bg_prompt()
        try:
            size = self._parse_len()
            if not 0 < size <= 65536 or self.path != '/v1/chat/completions':
                raise ValueError()
            raw_bytes = _read_exact(self.rfile, size)
            if raw_bytes is None:
                raise ValueError()
            payload = json.loads(raw_bytes.decode('utf-8', errors='replace'))
            msg = payload['messages'][-1]
            s = msg['content']
            if msg['role'] != 'user' or payload['model'] not in models or not isinstance(s, str):
                raise ValueError()
        except Exception:
            return self.reply({}, 400)
        timings = {'handoffMs': voice_context.elapsed(received)}
        pp_mode = _resolve_post_process_mode()
        try:
            out = edit(s, model, pp_mode, timings)
        except Exception:
            return self.reply({}, 503)
        started = time.monotonic()
        try:
            reg = voice.register(out) if out.strip() else None
        except Exception:
            reg = None
        timings['handoffMs'] += voice_context.elapsed(started)
        voice_context.record(out, **timings)
        self.reply({
            'id': 'local',
            'object': 'chat.completion',
            'created': int(time.time()),
            'model': payload['model'],
            'choices': [{'index': 0, 'message': {'role': 'assistant', 'content': out}, 'finish_reason': 'stop'}],
        })
        if cfg.get('post_process_backend', 'local') == 'opencode' and out.strip():
            _cache_put((pp_mode, out.strip()), out.strip())
        if _should_preroute():
            schedule_preroute(reg)


class Server(ThreadingHTTPServer):
    daemon_threads = True

    def handle_error(self, *args):
        pass

    def service_actions(self):
        voice.expire()
        ensure_session_file()
        if engine is not None and time.monotonic() - last >= IDLE_UNLOAD_SECONDS:
            if _mlock.acquire(blocking=False):
                try:
                    if engine is not None and time.monotonic() - last >= IDLE_UNLOAD_SECONDS:
                        _release_locked()
                finally:
                    _mlock.release()


def load_config(cfg_path=None, cfg_dict=None):
    """Load configuration, wire optional ticket/session paths, and reset runtime caches."""
    global cfg, model, secret, models, IDLE_UNLOAD_SECONDS, _session_path
    if cfg_dict is not None:
        loaded_cfg = dict(cfg_dict)
    else:
        path = Path(cfg_path) if cfg_path is not None else (base / 'local.json')
        loaded_cfg = json.loads(path.read_text(encoding='utf-8'))
    cfg = loaded_cfg
    model = cfg.get('model') or DEFAULT_MODEL
    secret = cfg.get('token') or ''
    models = tuple(dict.fromkeys((model, 'Qwen3-4B-Instruct-2507-4bit', 'Qwen2.5-1.5B-Instruct-4bit')))
    IDLE_UNLOAD_SECONDS = int(cfg.get('idle_unload_seconds', 300))

    voice.configure(cfg)
    voice_context.configure(cfg)
    _session_path = voice.session_path

    with _ecache_lock:
        _edit_cache.clear()
    with _originals_lock:
        _originals_map.clear()
    with _pcache_lock:
        _prompt_cache.clear()
    with _tcache_lock:
        _translate_cache.clear()
    cancel_live_preview()
    _ecache_load()
    _originals_load()
    return cfg


def _on_sigterm(*_):
    voice.clear_ticket()
    _clear_session_file()
    os._exit(0)


def main(cfg_path=None):
    load_config(cfg_path=cfg_path)
    signal.signal(signal.SIGTERM, _on_sigterm)
    ensure_session_file(force=True)
    if not cfg.get('lazy_local_model', True):
        try:
            with _mlock:
                editor = _ensure_loaded_locked(model)
                voice.warmup(editor)
                pgen.warmup(editor)
                del editor
        except Exception:
            pass
    port = int(cfg.get('port', DEFAULT_PORT))
    Server(('127.0.0.1', port), Handler).serve_forever(poll_interval=3)


if __name__ == '__main__':
    main()
