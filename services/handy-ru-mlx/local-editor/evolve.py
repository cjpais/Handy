"""Optional self-evolving local voice dictionary: distills recurring ASR->LLM corrections into pending proposals."""
import fcntl
import json
import os
import re
import sys
import threading
import time
from pathlib import Path

base = Path(__file__).resolve().parent
sys.path.insert(0, str(base))
sys.path.append(str(base.parent / "hooks"))

import opencode_prompt as ocp
import personal

BUFFER_PATH = base / "evolve_buffer.json"
HINTS_PATH = base / "asr_hints.json"
LOG_PATH = base / "evolve.log"
MAX_BUFFER = 80
MAX_HINTS = 50
DEFAULT_INTERVAL = 25

_LOCK = threading.Lock()
_REFLECTING = False

REFLECT_SYSTEM = (
    "You maintain two speech-to-text correction lists for a Russian-speaking software developer.\n"
    "You are given recent dictations: either (ASR -> LLM) pairs or raw Russian ASR transcripts (marked 'ASR (raw)').\n"
    "For 'ASR (raw)' entries, infer obvious phonetic distortions of IT/dev terms directly from Russian context.\n"
    "Return a JSON object with two arrays: {\"rules\": [...], \"hints\": [...]}.\n\n"
    "1. \"rules\" (exact auto-replacements applied BEFORE LLM to Russian dictations): ONLY unambiguous base-form (nominative) phonetic distortions of technical terms, tools, frameworks, or proper nouns.\n"
    "   - NEVER put ordinary Russian words, ambiguous acronyms, or unrelated proper nouns in \"rules\".\n"
    "   - NEVER put Russian verbs or inflected case/adjective forms in \"rules\" — they break Russian grammar.\n"
    "   - Each item: {\"a\": \"lowercase russian\", \"b\": \"Exact Latin Term\"}.\n\n"
    "2. \"hints\" (context-only hints for the LLM): recurring ASR mishearings of dev/git slang or ambiguous words that depend on context.\n"
    "   - NEVER put ordinary general vocabulary or standard Russian dev words in \"hints\".\n"
    "   - Each item: {\"heard\": \"lowercase russian\", \"means\": \"short English term\", \"when\": \"short context\"}.\n\n"
    "Skip anything already in the existing rules or hints lists. Return ONLY the JSON object."
)

_DENY_RULE_A = frozenset({
    "курсор", "нано", "интерфайс", "интерфейс", "нфс",
})
_RU_VERB_SUFFIX = re.compile(r"(?:ить|ать|ять|еть|уть|нуть|ться)$", re.I)
_UNCERTAIN_HINT_RE = re.compile(r"\b(?:unclear|possibly|unknown|verify with user|not sure)\b", re.I)


def _read_buffer():
    try:
        d = json.loads(BUFFER_PATH.read_text(encoding="utf-8"))
        if isinstance(d, dict) and isinstance(d.get("pairs"), list):
            return d
    except Exception:
        pass
    return {"pairs": [], "since_reflect": 0, "last_reflect_ts": 0}


def _write_buffer(d):
    tmp = BUFFER_PATH.with_suffix(".tmp")
    tmp.write_text(json.dumps(d, ensure_ascii=False, indent=1), encoding="utf-8")
    os.chmod(tmp, 0o600)
    tmp.replace(BUFFER_PATH)


def _log(msg):
    ts = time.strftime("%Y-%m-%d %H:%M:%S")
    try:
        with LOG_PATH.open("a", encoding="utf-8") as f:
            f.write(f"[{ts}] {msg}\n")
    except OSError:
        pass


def _is_safe_raw(raw):
    if not raw:
        return False
    raw = raw.strip()
    if len(raw) < 8 or len(raw) > 600:
        return False
    if "\n" in raw or "`" in raw:
        return False
    if personal.secret.search(raw):
        return False
    return True


def _is_safe_pair(raw, rewritten):
    if not _is_safe_raw(raw) or not rewritten:
        return False
    rewritten = rewritten.strip()
    if len(rewritten) > 800 or "\n" in rewritten or "`" in rewritten:
        return False
    if personal.secret.search(rewritten):
        return False
    return True


def _read_hints():
    try:
        d = json.loads(HINTS_PATH.read_text(encoding="utf-8"))
        if isinstance(d, dict) and isinstance(d.get("hints"), list):
            return d
    except Exception:
        pass
    return {"hints": []}


def _write_hints(d):
    tmp = HINTS_PATH.with_suffix(".tmp")
    tmp.write_text(json.dumps(d, ensure_ascii=False, indent=1) + "\n", encoding="utf-8")
    os.chmod(tmp, 0o600)
    tmp.replace(HINTS_PATH)


def _extract_json_payload(text):
    if not text:
        return [], []
    s = text.strip()
    if s.startswith("```"):
        lines = s.splitlines()
        if len(lines) >= 3:
            s = "\n".join(lines[1:-1]).strip()
    obj_start, obj_end = s.find("{"), s.rfind("}")
    arr_start, arr_end = s.find("["), s.rfind("]")
    if obj_start != -1 and obj_end > obj_start and (arr_start == -1 or obj_start < arr_start):
        try:
            data = json.loads(s[obj_start : obj_end + 1])
            if isinstance(data, dict):
                rules = data.get("rules") if isinstance(data.get("rules"), list) else []
                hints = data.get("hints") if isinstance(data.get("hints"), list) else []
                return rules, hints
        except Exception:
            pass
    if arr_start != -1 and arr_end > arr_start:
        try:
            arr = json.loads(s[arr_start : arr_end + 1])
            return (arr if isinstance(arr, list) else []), []
        except Exception:
            pass
    return [], []


def _hint_variants(heard):
    return [v.strip().casefold().replace("ё", "е") for v in str(heard or "").split("/") if v.strip()]


def _is_valid_hint(heard, means, when):
    if not isinstance(heard, str) or not isinstance(means, str) or not isinstance(when, str):
        return False
    heard, means, when = heard.strip(), means.strip(), when.strip()
    if not (2 <= len(heard) <= 44 and 2 <= len(means) <= 44 and len(when) <= 48):
        return False
    if not re.search(r"[а-яё]", heard, re.I):
        return False
    if _UNCERTAIN_HINT_RE.search(means) or _UNCERTAIN_HINT_RE.search(when):
        return False
    if personal.secret.search(heard) or personal.secret.search(means) or personal.secret.search(when):
        return False
    return True


def _is_valid_tech_rule(a, b):
    if not isinstance(a, str) or not isinstance(b, str):
        return False
    a, b = a.strip(), b.strip()
    if len(a) < 3 or len(a) > 36 or len(b) < 2 or len(b) > 38:
        return False
    if a.casefold() in _DENY_RULE_A:
        return False
    if " " not in a and _RU_VERB_SUFFIX.search(a):
        return False
    if not re.search(r"[а-яё]", a, re.I):
        return False
    if not re.fullmatch(r"[A-Za-z0-9][A-Za-z0-9 ._+-]{1,37}", b):
        return False
    if personal.secret.search(a) or personal.secret.search(b):
        return False
    if personal.risk.search(a) or personal.risk.search(b):
        return False
    return personal.valid(a, b)


def is_enabled(cfg):
    return bool(cfg and cfg.get("evolve_enabled", False))


def reflect(cfg, force=False):
    """Run one reflection pass over buffered pairs and add pending proposals."""
    global _REFLECTING
    if not force and not is_enabled(cfg):
        return []
    with _LOCK:
        if _REFLECTING:
            return []
        buf = _read_buffer()
        pairs = buf.get("pairs", [])
        interval = int((cfg or {}).get("evolve_interval", DEFAULT_INTERVAL))
        since = int(buf.get("since_reflect", 0))
        if not pairs or (not force and since < interval):
            return []
        _REFLECTING = True
        window = MAX_BUFFER if force else min(MAX_BUFFER, max(since, interval) + 5)
        sample = pairs[-window:]

    added = []
    added_hints = []
    try:
        existing = personal.read()
        existing_pairs = [
            f"{r['a']} -> {r['b']}" for r in existing.get("rules", []) if r.get("a") and r.get("b")
        ]
        hd_snapshot = _read_hints()
        existing_hints = [
            f"{h['heard']} -> {h['means']}"
            for h in (hd_snapshot.get("hints", []) + hd_snapshot.get("pending", []))
            if h.get("heard") and h.get("means")
        ]
        lines = [
            f"- ASR: {p['raw']}\n  LLM: {p['out']}" if p.get("out") else f"- ASR (raw): {p['raw']}"
            for p in sample
        ]
        user_msg = (
            "Existing rules (skip these):\n"
            + (", ".join(existing_pairs) if existing_pairs else "(none)")
            + "\n\nExisting hints (skip these):\n"
            + (", ".join(existing_hints) if existing_hints else "(none)")
            + "\n\nRecent dictations:\n"
            + "\n".join(lines)
        )
        reflect_cfg = dict(cfg or {})
        reflect_model = (cfg or {}).get("evolve_model")
        if reflect_model:
            reflect_cfg["opencode_model"] = reflect_model
        reflect_cfg["opencode_timeout"] = max(float(reflect_cfg.get("opencode_timeout") or 12), 45.0)
        msgs = [
            {"role": "system", "content": REFLECT_SYSTEM},
            {"role": "user", "content": user_msg},
        ]
        raw_reply = ocp._call_http_messages(msgs, max_tokens=1200, cfg=reflect_cfg, temperature=0.1)
        if raw_reply is None and reflect_model:
            raw_reply = ocp._call_http_messages(msgs, max_tokens=1200, cfg=cfg, temperature=0.1)
        rule_candidates, hint_candidates = _extract_json_payload(raw_reply)
        if rule_candidates:
            os.umask(0o077)
            with (personal.root / "personal.lock").open("a") as lock:
                fcntl.flock(lock, fcntl.LOCK_EX)
                d = personal.read()
                if d.get("enabled", True):
                    known_a = {r["a"].casefold() for r in d.get("rules", [])}
                    for item in rule_candidates:
                        if not isinstance(item, dict):
                            continue
                        a = str(item.get("a", "")).strip()
                        b = str(item.get("b", "")).strip()
                        if not _is_valid_tech_rule(a, b):
                            continue
                        if a.casefold() in known_a:
                            continue
                        if personal.cycle(d, a, b):
                            continue
                        if len(d["rules"]) >= 300:
                            break
                        d["rules"].append(
                            {"a": a, "b": b, "n": 0, "state": "pending", "source": "evolve", "scope": "code"}
                        )
                        known_a.add(a.casefold())
                        added.append((a, b))
                    if added:
                        personal.write(d)

        if hint_candidates:
            os.umask(0o077)
            with (personal.root / "personal.lock").open("a") as lock:
                fcntl.flock(lock, fcntl.LOCK_EX)
                hd = _read_hints()
                d_rules = personal.read().get("rules", [])
                known_variants = {
                    r["a"].casefold().replace("ё", "е")
                    for r in d_rules
                    if r.get("a")
                }
                for h in hd["hints"] + hd.setdefault("pending", []):
                    known_variants.update(_hint_variants(h.get("heard", "")))
                for item in hint_candidates:
                    if not isinstance(item, dict):
                        continue
                    heard = str(item.get("heard", "")).strip().lower()
                    means = str(item.get("means", "")).strip()
                    when = str(item.get("when", "")).strip()
                    if not _is_valid_hint(heard, means, when):
                        continue
                    variants = _hint_variants(heard)
                    if not variants or any(v in known_variants for v in variants):
                        continue
                    if len(hd["hints"]) + len(hd["pending"]) >= MAX_HINTS:
                        break
                    entry = {"heard": heard, "means": means}
                    if when:
                        entry["when"] = when
                    hd["pending"].append(entry)
                    known_variants.update(variants)
                    added_hints.append((heard, means))
                if added_hints:
                    _write_hints(hd)

        with _LOCK:
            buf = _read_buffer()
            buf["since_reflect"] = 0
            buf["last_reflect_ts"] = int(time.time())
            _write_buffer(buf)

        if added or added_hints:
            parts = []
            if added:
                parts.append("rules: " + ", ".join(f"{a} -> {b}" for a, b in added))
            if added_hints:
                parts.append("hints: " + ", ".join(f"{a} -> {b}" for a, b in added_hints))
            _log("PROPOSED: " + " | ".join(parts))
        else:
            _log(f"reflect ok (scanned {len(sample)} pairs, 0 new rules)")
    except Exception as exc:
        _log(f"reflect error: {type(exc).__name__}")
    finally:
        with _LOCK:
            _REFLECTING = False
    return added


def _enqueue(entry, cfg):
    def _worker():
        should_reflect = False
        with _LOCK:
            buf = _read_buffer()
            pairs = buf["pairs"]
            pairs.append(entry)
            if len(pairs) > MAX_BUFFER:
                buf["pairs"] = pairs[-MAX_BUFFER:]
            buf["since_reflect"] = int(buf.get("since_reflect", 0)) + 1
            _write_buffer(buf)
            interval = int(cfg.get("evolve_interval", DEFAULT_INTERVAL))
            if buf["since_reflect"] >= interval and not _REFLECTING:
                should_reflect = True
        if should_reflect:
            reflect(cfg, force=False)

    threading.Thread(target=_worker, daemon=True).start()


def record(raw_text, rewritten_text, cfg):
    """Non-blocking record of a dictation pair; opt-in via evolve_enabled=True."""
    if not is_enabled(cfg):
        return
    if not _is_safe_pair(raw_text, rewritten_text):
        return
    _enqueue({"raw": raw_text.strip(), "out": rewritten_text.strip()}, cfg)


def record_raw(raw_text, cfg):
    """Non-blocking record of a raw dictation; opt-in via evolve_enabled=True."""
    if not is_enabled(cfg):
        return
    if not _is_safe_raw(raw_text):
        return
    _enqueue({"raw": raw_text.strip(), "out": ""}, cfg)


if __name__ == "__main__":
    cfg_data = json.loads((base / "local.json").read_text(encoding="utf-8"))
    if "--reflect" in sys.argv:
        learned = reflect(cfg_data, force=True)
        print("Learned:", learned)
    elif "--status" in sys.argv:
        buf = _read_buffer()
        rules = personal.read().get("rules", [])
        print(
            json.dumps(
                {
                    "buffered_pairs": len(buf.get("pairs", [])),
                    "since_reflect": buf.get("since_reflect", 0),
                    "active_rules": len([r for r in rules if r.get("state") == "active"]),
                    "rules": rules,
                },
                ensure_ascii=False,
                indent=2,
            )
        )
    else:
        print("Usage: python evolve.py [--reflect | --status]")
