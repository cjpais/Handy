"""Bounded, read-only vocabulary discovery and ephemeral Handy stage timings."""

import hashlib
import json
import os
import re
import select
import shutil
import socket
import stat
import struct
import subprocess
import threading
import time
from collections.abc import Iterator
from pathlib import Path


def _default_projects() -> Path:
    env = os.environ.get('HANDY_PROJECTS_DIR')
    if env:
        return Path(env).expanduser()
    return Path.home() / '.t3/projects'


def _default_extra_roots() -> tuple[Path, ...]:
    raw = os.environ.get('HANDY_CONTEXT_ROOTS', '').strip()
    if not raw:
        return ()
    return tuple(Path(p).expanduser() for p in raw.split(os.pathsep) if p.strip())


def _default_kb() -> Path:
    env = os.environ.get('HANDY_KB_PROJECTS_DIR')
    if env:
        return Path(env).expanduser()
    return Path.home() / 'kb-vault/projects'


def _find_rg() -> str | None:
    for candidate in (shutil.which('rg'), '/opt/homebrew/bin/rg', '/usr/local/bin/rg'):
        if candidate and os.path.isfile(candidate) and os.access(candidate, os.X_OK):
            return candidate
    return None


_PROJECTS = _default_projects()
_EXTRA_ROOTS: tuple[Path, ...] = _default_extra_roots()
_KB = _default_kb()
_RG = _find_rg()
_MAX_TERMS = 160
_TTL = 60
_LOCK = threading.Lock()
_CACHE: dict[Path, tuple[float, tuple[str, ...]]] = {}
_PENDING: dict[Path, threading.Event] = {}
_STAGES: dict[bytes, tuple[float, dict[str, float]]] = {}
_SKIP = frozenset({
    'node_modules', 'vendor', 'build', 'target', 'dist', 'venv', 'coverage',
    'generated', 'out', 'tmp', 'cache', 'logs', 'fixtures', '__pycache__',
})
_PRIVATE = re.compile(
    r'secret|credential|private|password|passwd|api[_-]?key|access[_-]?key|token|'
    r'keychain|auth[_-]?key|id_rsa|id_ed25519|^env(?:\.|$)|^sk[-_]|^gh[pousr]_', re.I,
)
_WORD = re.compile(r'[a-zA-Zа-яА-ЯёЁ][a-zA-Zа-яА-ЯёЁ0-9_-]{1,39}')
_SOURCE = frozenset('ts tsx js jsx mjs py go rs swift java kt cs cpp h vue svelte rb'.split())
_MANIFESTS = {'package.json', 'Cargo.toml', 'pyproject.toml', 'requirements.txt', 'go.mod'}
_DECL = re.compile(
    r'^[ \t]*(?:(?:export|default|public|private|protected|static|async|abstract|pub|open)\s+)*'
    r'(?:(?:class|interface|struct|enum|type|function|def|fn|func)\s+(?:\([^()\n]*\)\s*)?'
    r'|(?:const|let)\s+(?=[\w]+\s*=\s*(?:async\s+)?(?:\(|function\b)))'
    r'([\w]+)', re.M,
)


def configure(cfg: dict | None = None) -> None:
    """Update allowed project roots and KB path from env vars and optional local.json."""
    global _PROJECTS, _EXTRA_ROOTS, _KB
    cfg = cfg or {}
    if os.environ.get('HANDY_PROJECTS_DIR'):
        _PROJECTS = Path(os.environ['HANDY_PROJECTS_DIR']).expanduser()
    elif isinstance(cfg.get('projects_dir'), str) and cfg['projects_dir'].strip():
        _PROJECTS = Path(cfg['projects_dir'].strip()).expanduser()
    else:
        _PROJECTS = Path.home() / '.t3/projects'

    extra: list[Path] = list(_default_extra_roots())
    cfg_roots = cfg.get('context_roots')
    if isinstance(cfg_roots, list):
        for entry in cfg_roots:
            if isinstance(entry, str) and entry.strip():
                extra.append(Path(entry.strip()).expanduser())
    _EXTRA_ROOTS = tuple(dict.fromkeys(extra))

    if os.environ.get('HANDY_KB_PROJECTS_DIR'):
        _KB = Path(os.environ['HANDY_KB_PROJECTS_DIR']).expanduser()
    elif isinstance(cfg.get('kb_projects_dir'), str) and cfg['kb_projects_dir'].strip():
        _KB = Path(cfg['kb_projects_dir'].strip()).expanduser()
    else:
        _KB = Path.home() / 'kb-vault/projects'

    with _LOCK:
        _CACHE.clear()


class ClientDisconnected:
    """Stop local generation when its sole consumer aborts the HTTP request."""

    def __init__(self, connection: socket.socket) -> None:
        self.connection = connection

    def is_set(self) -> bool:
        """Detect EOF without consuming any subsequent request data."""
        try:
            return bool(select.select([self.connection], [], [], 0)[0]) and not self.connection.recv(
                1, socket.MSG_PEEK | socket.MSG_DONTWAIT
            )
        except BlockingIOError:
            return False
        except OSError:
            return True


def elapsed(start: float) -> float:
    """Return milliseconds since a monotonic timestamp."""
    return round((time.monotonic() - start) * 1000, 3)


def _digest(text: str) -> bytes:
    """Key timings without retaining transcription text."""
    return hashlib.sha256(' '.join(text.split()).encode()).digest()


def record(text: str, **stages: float) -> None:
    """Start a new measurement on handoff and merge subsequent stage results."""
    key = _digest(text)
    now = time.monotonic()
    with _LOCK:
        then, prior = _STAGES.pop(key, (now, {}))
        if 'handoffMs' not in stages and now - then < 300:
            stages = prior | stages
        if len(_STAGES) >= 128:
            _STAGES.pop(next(iter(_STAGES)))
        _STAGES[key] = now, stages


def timings_for(text: str) -> dict[str, float]:
    """Return recent measurements only for an exact normalized utterance."""
    key = _digest(text)
    with _LOCK:
        then, stages = _STAGES.get(key, (0, {}))
        return dict(stages) if time.monotonic() - then < 300 else {}


def _safe(parts: tuple[str, ...]) -> bool:
    """Exclude hidden, generated and private path components."""
    return all(not p.startswith('.') and p.lower() not in _SKIP and not _PRIVATE.search(p)
               for p in parts)


def _project(cwd: str) -> Path | None:
    """Authorize real top-level project directories, never symlink aliases."""
    if not cwd or len(cwd) > 1024 or not cwd.isprintable() or '\ufffd' in cwd:
        return None
    path = Path(cwd)
    if not path.is_absolute():
        return None
    root = None
    for extra in _EXTRA_ROOTS:
        if path.is_relative_to(extra):
            root = extra
            break
    if root is None:
        if path.is_relative_to(_PROJECTS) and path != _PROJECTS:
            root = _PROJECTS / path.relative_to(_PROJECTS).parts[0]
        else:
            return None
    if not _safe(path.relative_to(root.parent).parts):
        return None
    try:
        # Reject links before dereferencing them, including in a nested cwd.
        current = Path(path.anchor)
        for component in path.parts[1:]:
            current /= component
            if not stat.S_ISDIR(current.lstat().st_mode):
                return None
        if root.stat().st_uid != os.getuid() or not stat.S_ISDIR((root / '.git').lstat().st_mode):
            return None
    except OSError:
        return None
    return root


def _read(path: Path, limit: int) -> bytes:
    """Read a capped prefix, never pipes, hardlinks or symlinked files."""
    try:
        if path.parent.resolve(strict=True) != path.parent:
            return b''
        fd = os.open(path, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK)
        try:
            info = os.fstat(fd)
            if not stat.S_ISREG(info.st_mode) or info.st_nlink != 1 or info.st_uid != os.getuid():
                return b''
            return os.read(fd, min(limit, info.st_size))
        finally:
            os.close(fd)
    except (OSError, RuntimeError):
        return b''


def _files(root: Path, deadline: float) -> Iterator[Path]:
    """Use the installed ignore-aware file walker, not project Git hooks/config."""
    rg_bin = _RG or _find_rg()
    if not rg_bin:
        return
    args = [rg_bin, '--no-config', '--files', '--null', '--no-follow', '--no-ignore-parent',
            '--one-file-system', '--threads=1', '--max-depth=12']
    args.extend(f'--glob=!**/{name}/**' for name in sorted(_SKIP))
    with subprocess.Popen(args, cwd=root, env={'HOME': str(Path.home())}, stdin=subprocess.DEVNULL,
                          stdout=subprocess.PIPE, stderr=subprocess.DEVNULL) as proc:
        assert proc.stdout is not None
        pending = b''
        try:
            for _ in range(128):
                timeout = deadline - time.monotonic()
                if timeout <= 0 or not select.select([proc.stdout], [], [], timeout)[0]:
                    break
                block = os.read(proc.stdout.fileno(), 8192)
                if not block:
                    break
                entries = (pending + block).split(b'\0')
                pending = entries.pop()
                for entry in entries:
                    path = Path(os.fsdecode(entry))
                    if path.is_absolute() or not _safe(path.parts):
                        continue
                    if path.name in _MANIFESTS or path.suffix[1:] in _SOURCE:
                        yield path
        finally:
            if proc.poll() is None:
                proc.kill()


def _index(root: Path) -> dict[bytes, tuple[int, int]]:
    """Read Git v2/v3 tracked path mtimes without executing Git or any filters."""
    data = _read(root / '.git/index', 2 << 20)
    if len(data) < 12 or data[:4] != b'DIRC':
        return {}
    version, count = struct.unpack_from('>II', data, 4)
    if version not in (2, 3):
        return {}
    result = {}
    pos = 12
    for _ in range(min(count, 12000)):
        if pos + 62 >= len(data):
            break
        start = pos + (64 if data[pos + 60] & 0x40 else 62)
        end = data.find(b'\0', start, start + 1024)
        if end < 0:
            break
        result[data[start:end]] = struct.unpack_from('>II', data, pos + 8)
        pos += (end + 8 - pos) & ~7
    return result


def _dependencies(path: Path) -> Iterator[str]:
    """Extract manifest keys only, never dependency values or script text."""
    raw = _read(path, 65536).decode('utf-8', 'replace')
    if path.name == 'package.json':
        try:
            data = json.loads(raw)
        except (ValueError, RecursionError):
            return
        if isinstance(data, dict):
            for section in ('dependencies', 'devDependencies', 'peerDependencies'):
                entries = data.get(section)
                if isinstance(entries, dict):
                    for name in entries:
                        yield name.rsplit('/', 1)[-1]
    elif path.name == 'go.mod':
        yield from re.findall(r'^\s*(?:require\s+)?[\w./-]+/([\w-]+)\s+v\d', raw, re.M)
    elif path.name == 'requirements.txt':
        yield from re.findall(r'^([\w-]+)(?=[<>=!~\[;\s]|$)', raw, re.M)
    else:
        section = ''
        for line in raw.splitlines():
            if line.startswith('['):
                section = line.strip('[] ')
            elif section.endswith('dependencies'):
                yield line.partition('=')[0].strip()
            elif section == 'project' and line.startswith('dependencies'):
                yield from re.findall(r'["\']([\w-]+)(?=[<>=!~\[;"\'])', line)


def _kb_terms(root: Path) -> Iterator[str]:
    """Read only title words and tags of the matching active local KB project card."""
    slug = root.name
    card = _read(_KB / f'{slug}.md', 4096).decode('utf-8', 'replace')
    header, sep, _ = card.partition('\n---\n')
    if not sep or not header.startswith('---\n'):
        return
    fields = dict(re.findall(r'^(id|status|tags|title):[ \t]*(.*)$', header, re.M))
    if fields.get('id') != f'projects/{slug}' or fields.get('status') != 'active':
        return
    yield from (t.strip(' "\'') for t in fields.get('tags', '').strip('[]').split(','))
    yield from re.findall(r'[\w-]+', fields.get('title', ''))


def _scan(root: Path) -> tuple[str, ...]:
    """Prioritize active work and reserve room for dependencies, symbols and filenames."""
    deadline = time.monotonic() + 0.35
    terms: dict[str, str] = {}

    def add(word: str) -> None:
        if (_WORD.fullmatch(word) and not _PRIVATE.search(word)
                and not re.search(r'\d{6}|[a-fA-F\d]{12}|[A-Za-z0-9]{24,}\d', word)):
            terms.setdefault(word.casefold(), word)

    add(root.name)
    head = _read(root / '.git/HEAD', 256).decode('utf-8', 'replace').strip()
    if head.startswith('ref: refs/heads/') and not _PRIVATE.search(head):
        for word in head.removeprefix('ref: refs/heads/').split('/')[-4:]:
            add(word)
    for word in _kb_terms(root):
        add(word)
        if len(terms) >= 28:
            break
    tracked = _index(root)
    sources = []
    manifests = []
    for rel in _files(root, deadline - 0.12):
        if time.monotonic() >= deadline - 0.12 or len(sources) >= 5000:
            break
        path = root / rel
        if rel.name in _MANIFESTS:
            manifests.append(path)
            continue
        try:
            info = path.lstat()
        except OSError:
            continue
        if not stat.S_ISREG(info.st_mode) or info.st_nlink != 1 or info.st_uid != os.getuid():
            continue
        changed = tracked.get(os.fsencode(rel)) != divmod(info.st_mtime_ns, 10**9)
        sources.append((changed, info.st_mtime_ns, path))
    sources.sort(reverse=True)

    def add_source(path: Path) -> None:
        """Retain the extension of distinctive filenames, not generic names like index."""
        stem = path.stem.split('.')[0]
        add(stem)
        if (stem.casefold() in terms and path.stem == stem
                and re.search(r'[a-z][A-Z]|[_-]', stem)):
            terms[stem.casefold()] = path.name

    for _, _, path in sources[:32]:
        add_source(path)
    for manifest in sorted(manifests, key=lambda p: len(p.parts))[:12]:
        if time.monotonic() >= deadline:
            break
        for dep in _dependencies(manifest):
            add(dep)
            if len(terms) >= 76:
                break
        if len(terms) >= 76:
            break
    for _, _, path in sources[:48]:
        if time.monotonic() >= deadline or len(terms) >= _MAX_TERMS:
            break
        source = _read(path, 16384).decode('utf-8', 'replace')
        for match in _DECL.finditer(source):
            add(match[1])
            if len(terms) >= _MAX_TERMS:
                break
    for _, _, path in sources[32:]:
        if len(terms) >= _MAX_TERMS:
            break
        add_source(path)
    return tuple(terms.values())[:_MAX_TERMS]


def _refresh(root: Path, done: threading.Event) -> None:
    """Publish immutable results without holding the cache lock during file I/O."""
    try:
        terms = _scan(root)
        with _LOCK:
            if len(_CACHE) >= 16 and root not in _CACHE:
                _CACHE.pop(next(iter(_CACHE)))
            _CACHE[root] = time.monotonic(), terms
    except OSError:
        # If the walker is unavailable, do not fall back to scanning ignored files.
        pass
    finally:
        with _LOCK:
            _PENDING.pop(root, None)
            done.set()


def context(cwd: str) -> tuple[str, ...] | None:
    """Serve warm results immediately, coalescing cold requests and stale refreshes."""
    root = _project(cwd)
    if root is None:
        return None
    with _LOCK:
        cached = _CACHE.get(root)
        if cached and time.monotonic() - cached[0] < _TTL:
            return cached[1]
        done = _PENDING.get(root)
        if done is None and len(_PENDING) < 2:
            done = threading.Event()
            _PENDING[root] = done
            threading.Thread(target=_refresh, args=(root, done), daemon=True).start()
        if cached or done is None:
            return cached[1] if cached else ()
    done.wait(0.4)
    with _LOCK:
        return _CACHE.get(root, (0, ()))[1]
