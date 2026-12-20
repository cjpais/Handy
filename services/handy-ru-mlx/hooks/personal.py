"""Local phrase pairs. Never persist examples, field contents or audio."""

import fcntl
import json
import os
import re
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import metrics

root = Path(__file__).resolve().parent
db = root / "personal.json"
socket_path = str(root / "learn.sock")
secret = re.compile(
    r"(?i)(?:парол|пасворд|ключ доступа|код подтверждения|код из смс|токен|секрет|passw|api[ _-]?key|bearer|secret|seed phrase|private key|sk-|gh[pousr]_|https?://|@|\d{5}|[a-zA-Z0-9_+-]{32})"
)
word = r"[A-Za-zА-ЯЁа-яё]+(?:[-.][A-Za-zА-ЯЁа-яё]+)*"
risk = re.compile(
    r"(?i)\b(?:не|ни|нет|да|ли|или|и|без|нельзя|никогда|никто|только|кроме|до|после|вместо|все|всё|стоп|main|master|dev|prod|production|staging|true|false|not|no|yes|delete|drop|push|force|reset|remove|rm|(?:удал|отмен|сотр|публику|выключ|включ|запрет|разреш|плат|перевед|запуст|отправ|слей|смёрж|смерж|добав|запуш|меня|останов|сохран)\w*)\b"
)


def valid(a, b):
    return a != b and all(
        2 <= len(x) <= 44
        and re.fullmatch(word + "(?: " + word + "){0,3}", x)
        and not secret.search(x)
        and not risk.search(x)
        and not re.search("[a-zA-Z]{22}", x)
        for x in (a, b)
    )


def read():
    try:
        return json.loads(db.read_text())
    except FileNotFoundError:
        return dict(enabled=True, rules=[])


def write(d):
    tmp = db.with_suffix(".new")
    with tmp.open("w") as f:
        json.dump(d, f, ensure_ascii=False, indent=1)
    tmp.replace(db)


def active(d):
    return (
        [r for r in d["rules"] if r["state"] == "active" and valid(r["a"], r["b"])]
        if d.get("enabled")
        else []
    )


def cycle(d, a, b):
    return any(
        re.search(r"(?i)(?<!\w)" + re.escape(t) + r"(?!\w)", u)
        for r in d["rules"]
        if r["state"] == "active" and r["a"].casefold() != a.casefold()
        for t, u in [(a, r["b"]), (r["a"], b)]
    )


def apply(s, d=None, ctx=None):
    try:
        if d is None:
            d = read()
        if not d.get("enabled") or not d.get("rules"):
            return s, []
        ctx = ctx or metrics.profile(s)
        rules = {
            r["a"].casefold(): r["b"]
            for scope in ("all", ctx)
            for r in active(d)
            if r.get("scope", "code" if r.get("source") == "evolve" else "all") == scope
        }
        if not rules or secret.search(s) or s.startswith(("git ", "$ ", "/")):
            return s, []
        found = []

        def sub(m):
            if not m[1]:
                return m[0]
            b = rules[m[1].casefold()]
            found.append((m[1], b))
            return b

        rx = (
            r"```[\s\S]*?```|`[^`\n]*`|\S*[/@=]\S*|(?<![\w./#-])("
            + "|".join(map(re.escape, sorted(rules, key=len, reverse=True)))
            + r")(?![\w/-]|\.\w)"
        )
        return re.sub(rx, sub, s, flags=re.I), found
    except Exception:
        return s, []


def observe(old, new, d):
    if (
        not d["enabled"]
        or not old
        or not new
        or max(len(old), len(new)) > 700
        or secret.search(old + " " + new)
    ):
        return
    import difflib

    try:
        event = metrics.correction(old)
    except Exception:
        event = None
    correlated = bool(event)
    ctx, hits = event or (metrics.profile(old), [])
    seen = {(a.casefold(), b.casefold()) for a, b in hits}
    if any(x in old + new for x in ("`", "/", "=", "\n", "•", "*", "<", ">")):
        return
    parts = lambda s: re.findall(word + r"|\d+|[^\s]", s)
    x, y = map(parts, (old, new))
    changes = [
        v for v in difflib.SequenceMatcher(None, x, y, autojunk=False).get_opcodes() if v[0] != "equal"
    ]
    if len(changes) != 1:
        return
    tag, i, j, k, l = changes[0]
    if tag != "replace" or min(i + len(x) - j, k + len(y) - l) < 2:
        return
    a, b = " ".join(x[i:j]), " ".join(y[k:l])
    if not valid(a, b) or a not in old or b not in new:
        return
    targets = [
        rule
        for rule in active(d)
        if rule["b"].casefold() == a.casefold() and rule.get("scope", "all") in (ctx, "all")
    ]
    if targets:
        for rule in targets:
            if (
                rule.get("source") in ("evolve", "auto", "manual_edit")
                and rule["a"].casefold() == b.casefold()
                and (b.casefold(), a.casefold()) in seen
            ):
                rule.update(state="pending", reverted=True, confirmed_edits=0, audio_votes=0)
        return
    r = next(
        (
            r
            for r in d["rules"]
            if r["a"].casefold() == a.casefold() and r["b"] == b and r.get("scope", "all") == ctx
        ),
        None,
    )
    if not r:
        if len(d["rules"]) >= 300:
            return
        r = dict(a=a, b=b, n=0, state="pending", scope=ctx, source="manual_edit")
        d["rules"].append(r)
    r["n"] += 1
    r["observations"] = r.get("observations", 0) + 1
    if correlated:
        r["confirmed_edits"] = r.get("confirmed_edits", 0) + 1


def promote(d, r):
    a, b = r["a"], r["b"]
    ctx = r.get("scope")
    if ctx != "code" or not d.get("enabled") or r.get("reverted") or r["state"] != "pending":
        return False
    blocked = json.loads((root / "contexts.json").read_text())["blocked"]
    if a.casefold() in blocked or a.casefold() in d.get("deleted", []) or not valid(a, b) or cycle(d, a, b):
        return False
    if any(
        other is not r and other["a"].casefold() == a.casefold() and other.get("scope", "all") in ("all", ctx)
        for other in d["rules"]
    ):
        return False
    if r.get("audio_votes", 0) < 3 or r.get("source") == "manual_edit":
        return False
    if len(a) < 3 or a.casefold() == b.casefold():
        return False
    r.update(state="active", source="auto")
    return True


def notify(s):
    try:
        if not os.path.exists(socket_path):
            return
        import socket

        if len(s) > 700 or secret.search(s) or "\n" in s or len(s.split()) < 3:
            s = ""
        with socket.socket(socket.AF_UNIX, socket.SOCK_DGRAM) as sock:
            sock.setblocking(False)
            sock.sendto(("H1:" + s).encode(), socket_path)
    except OSError:
        pass


def change(req):
    os.umask(0o077)
    with (root / "personal.lock").open("a") as lock:
        fcntl.flock(lock, fcntl.LOCK_EX)
        d = read()
        op = req["op"]
        if op == "observe":
            observe(req["old"], req["new"], d)
        elif op == "toggle":
            d["enabled"] = not d["enabled"]
        elif op == "clear":
            import sqlite3

            history = root.parent / "history.db"
            if history.exists():
                with sqlite3.connect(history.as_uri() + "?mode=ro", uri=True) as conn:
                    d["after_id"] = conn.execute(
                        "SELECT coalesce(max(id),0) FROM transcription_history"
                    ).fetchone()[0]
            d["rules"] = []
            d["deleted"] = []
        else:
            a, b = req["a"].strip(), req["b"].strip()
            if op == "delete":
                d["deleted"] = sorted(set(d.get("deleted", [])) | {a.casefold()})
                d["rules"] = [r for r in d["rules"] if (r["a"], r["b"]) != (a, b)]
            elif op == "approve":
                if not valid(a, b) or cycle(d, a, b):
                    return False
                matches = [
                    r
                    for r in d["rules"]
                    if r["a"].casefold() == a.casefold()
                    and r["b"] == b
                    and r["state"] == "pending"
                    and ("proposal" not in req or r == req["proposal"])
                ]
                if len(matches) > 1 or ("proposal" in req and not matches):
                    return False
                match = matches[0] if matches else {}
                scope = req.get("scope", match.get("scope", "all"))
                if scope not in ("code", "general", "all"):
                    return False
                d["rules"] = [
                    r
                    for r in d["rules"]
                    if r is not match
                    and (
                        r["state"] == "pending"
                        or r["a"].casefold() != a.casefold()
                        or (scope != "all" and r.get("scope", "all") != scope)
                    )
                ]
                d["rules"].append(
                    dict(match, a=a, b=b, n=match.get("n", 0), state="active", source="manual", scope=scope)
                )
            else:
                return False
        if op in ("toggle", "clear"):
            try:
                metrics.record("", "general", [])
            except (OSError, ValueError, KeyError):
                pass
        if d != read():
            write(d)
    return True


if __name__ == "__main__":
    sys.exit(0 if change(json.load(sys.stdin)) else 1)
