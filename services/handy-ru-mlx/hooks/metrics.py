"""Match an edit to the latest paste without storing a second copy of personal rules."""

import hashlib
import json
import pathlib
import re
import sqlite3
import subprocess
import threading
import time

root = pathlib.Path(__file__).resolve().parent

# Mixed applications are classified from the utterance alone, never from the page.
technical = re.compile(
    r"(?i)\b(?:github|gitlab|git|гит[ -]?(?:хаб|лаб)\w*|пулл?[ -](?:реквест|риквест)\w*|юнит[ -]тест\w*|б[эе]к[ -]?[эе]нд\w*|фронт[ -]?[эе]нд\w*|docker|докер\w*|kubernetes|кубернетес\w*|репозитор\w*|коммит\w*|депло\w*|рефактор\w*|typescript|тайпскрипт\w*|react|npm|localhost|codex|openai|chatgpt|mcp|api|апи|t3 code|pr|ci/cd)\b"
)


def profile(text=""):
    try:
        config = json.loads((root / "contexts.json").read_text())
        if not config["apps"]:
            return config["default"]

        def info(*args):
            return subprocess.check_output(
                ["/usr/bin/lsappinfo", *args], text=True, timeout=0.08, stderr=subprocess.DEVNULL
            ).strip()

        bundle = re.search(r'bundleID\s*=\s*"([^"]+)"', info("info", "-only", "bundleid", info("front")))[1]
        mode = config["apps"].get(bundle.lower(), config["default"])
        if mode == "mixed":
            return "code" if technical.search(text) else "general"
        return mode
    except Exception:
        return "general"


def digest(s):
    return hashlib.sha256(s.strip().encode()).hexdigest()


def connect():
    """Let the local review tool read legacy counts without creating a disk database."""
    path = root / "metrics.db"
    if path.is_file():
        return sqlite3.connect(path.as_uri() + "?mode=ro", uri=True, timeout=0.04)
    db = sqlite3.connect(":memory:")
    db.execute("CREATE TABLE counts(profile TEXT, a TEXT, b TEXT, hits INTEGER, edits INTEGER)")
    return db


_lock = threading.Lock()
_last = None


def exchange(msg=None):
    global _last
    with _lock:
        now = time.monotonic()
        if _last and now - _last[0] > 180:
            _last = None
        if not msg or msg.get("clear"):
            _last = None
            return None
        if "hits" in msg:
            _last = (now, msg["digest"], msg["profile"], msg["hits"])
        elif _last and _last[1] == msg["digest"]:
            event, _last = _last, None
            return event[2:]
    return None


def request(msg):
    import http.client

    cfg = json.loads((root.parent / "LocalEditor/local.json").read_text())
    conn = http.client.HTTPConnection("127.0.0.1", cfg["port"], timeout=0.05)
    try:
        conn.request(
            "POST", "/memory/event", json.dumps(msg).encode(), {"Authorization": "Bearer " + cfg["token"]}
        )
        return json.loads(conn.getresponse().read()).get("event")
    finally:
        conn.close()


def record(text, ctx, hits):
    if len(text) > 700 or len(text.split()) < 3 or "\n" in text:
        return request({"clear": True})
    return request({"digest": digest(text), "profile": ctx, "hits": hits})


def correction(old):
    return request({"digest": digest(old)})
