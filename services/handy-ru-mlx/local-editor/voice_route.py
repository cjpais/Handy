"""One-use handoff from Handy to an optional desktop composer. No disk history."""
import hashlib
import json
import os
import re
import secrets
import tempfile
import threading
import time
from copy import deepcopy
from pathlib import Path


def _load_local_cfg():
    try:
        data = json.loads((Path(__file__).resolve().parent / 'local.json').read_text(encoding='utf-8'))
        return data if isinstance(data, dict) else {}
    except Exception:
        return {}


def _resolve_ticket_path(cfg=None):
    env_dir = (os.environ.get('HANDY_TICKET_DIR') or '').strip()
    if env_dir:
        return Path(env_dir).expanduser() / 'handy-ticket.json'
    source = cfg if cfg is not None else _load_local_cfg()
    ticket_dir = (source.get('ticket_dir') or '').strip() if isinstance(source, dict) else ''
    if ticket_dir:
        return Path(ticket_dir).expanduser() / 'handy-ticket.json'
    return None


def _resolve_origin(cfg=None):
    env_origin = (os.environ.get('HANDY_ORIGIN') or '').strip()
    if env_origin:
        return env_origin
    source = cfg if cfg is not None else _load_local_cfg()
    origin = (source.get('origin') or '').strip() if isinstance(source, dict) else ''
    return origin or 'http://127.0.0.1'


ticket_path = None
session_path = None
ORIGIN = 'http://127.0.0.1'

_lock = threading.Lock()
_recent = None
_preroute_digest = None
_preroute_event = None
_preroute_value = None


def clear_ticket():
    if not ticket_path:
        return
    try:
        ticket_path.unlink(missing_ok=True)
    except OSError:
        pass


def configure(cfg=None):
    """Resolve optional ticket/session paths and allowed CORS origin."""
    global ticket_path, session_path, ORIGIN
    ticket_path = _resolve_ticket_path(cfg)
    session_path = ticket_path.with_name('handy-session.json') if ticket_path else None
    ORIGIN = _resolve_origin(cfg)
    clear_ticket()


configure()


def _expire_locked():
    global _recent, _preroute_digest, _preroute_event, _preroute_value
    if _recent and time.monotonic() - _recent[0] > 10:
        _recent = None
        _preroute_digest = None
        if _preroute_event is not None:
            _preroute_event.set()
        _preroute_event = None
        _preroute_value = None
        clear_ticket()


def expire():
    with _lock:
        _expire_locked()


def register(text):
    global _recent, _preroute_digest, _preroute_event, _preroute_value
    text = text.strip()
    if not text:
        return None
    nonce = secrets.token_hex(32)
    digest = hashlib.sha256(text.encode()).hexdigest()
    ev = threading.Event()
    with _lock:
        prev_ev = _preroute_event
        _recent = (time.monotonic(), digest, text, nonce)
        _preroute_digest = digest
        _preroute_event = ev
        _preroute_value = None
        if prev_ev is not None:
            prev_ev.set()
        tmp_name = None
        try:
            if ticket_path and ticket_path.parent.exists():
                with tempfile.NamedTemporaryFile(mode='w', dir=ticket_path.parent, delete=False) as tmp:
                    tmp_name = tmp.name
                    json.dump(dict(nonce=nonce, until=int(time.time() * 1000) + 10000), tmp)
                os.chmod(tmp_name, 0o600)
                os.replace(tmp_name, ticket_path)
                tmp_name = None
        except OSError:
            if tmp_name:
                try:
                    os.unlink(tmp_name)
                except OSError:
                    pass
    return digest, text, ev


def finish_preroute(digest, ev, value):
    global _preroute_value
    with _lock:
        if _preroute_digest == digest and _preroute_event is ev:
            _preroute_value = value
    if ev is not None:
        ev.set()


def take_with_ticket(ticket_bytes, digest_hex):
    """Atomically verify the one-use ticket and consume the matching handoff."""
    global _recent
    with _lock:
        _expire_locked()
        if not (_recent and secrets.compare_digest(_recent[3].encode('ascii'), ticket_bytes)):
            return False, None, None, None
        if not secrets.compare_digest(_recent[1].encode('ascii'), digest_hex.encode('ascii')):
            return True, None, None, None
        text = _recent[2]
        ev = _preroute_event if _preroute_digest == digest_hex else None
        val = _preroute_value if _preroute_digest == digest_hex else None
        _recent = None
        clear_ticket()
        return True, text, ev, val


def read_preroute(digest, ev, val):
    if val is not None:
        return val
    if ev is not None and ev.wait(timeout=1.5):
        with _lock:
            if _preroute_digest == digest:
                return _preroute_value
    return None


SYSTEM = """Классифицируй запрос пользователя одной цифрой 0-7:
0=обычный разговор или общий вопрос НЕ про код/проект (macOS, быт, софт, советы, тексты)
1=как устроен код в проекте / где лежит в коде
2=причина бага, ошибки, сбоя, падения в коде или сервисе
3=код-ревью PR, аудит кода, жёсткая валидация/тестирование системы
4=написать/изменить/починить код, конфиг, скрипт или фичу
5=архитектура системы, выбор технического подхода, микросервисы
6=улучшить/переписать сам промпт или ТЗ (НЕ правка кода генератора промптов)
7=переосмыслить задачу с позиции эксперта / под другим углом

Примеры:
"Посоветуй менеджер окон для macOS" -> 0
"Почему на маке быстро садится батарея?" -> 0
"Сделай выжимку из этого текста" -> 0
"Спасибо, всё ок" -> 0
"Как в проекте работает авторизация?" -> 1
"Почему падает вебсокет в проде?" -> 2
"Сделай ревью PR на уязвимости" -> 3
"Провалидируй систему агентами и найди слабые места" -> 3
"Добавь тёмную тему в сайдбар" -> 4
"Почини генерацию промптов в prompt_gen.py" -> 4
"Вынести биллинг в микросервис или оставить монолит?" -> 5
"Собери чёткий промпт для агента" -> 6
"Посмотри на задачу глазами архитектора" -> 7
Ответь только одной цифрой."""
ROUTES = ('', 'how', 'why', 'interrogate', 'poteto-mode', 'architect', 'sharpen', 'reframe')

DIRECT = [
    ('poteto-mode', r'poteto[- ]?mode\b|пот[еэ]йт[оа][- ]?мод\w*|пот[еэ]т[оа][- ]?мод\w*|потейтамод\w*|по[- ]?мод\b'),
    ('interrogate', r'interrogat\w*|интер+о?гейт\w*|интергейт\w*'),
    ('reflect', r'reflect\b|рефлект(?:ор)?\b'),
    ('reframe', r'ре[йи]?фре[йи]?м\w*|ри[йи]?фре[йи]?м\w*|reframe\b|переосмысл|(?:посмотр|взглян|разбер|оцен|подойд)\w*.{0,24}(?:с другой сторон|под другим угл|с другого ракурс)|профессиональн\w* (?:термин|точк|язык)|как (?:бы )?(?:эксперт|профессионал)'),
    ('sharpen', r'шарпен\w*|sharpen\b|переформулир|перепиш\w* (?:мне |мой |этот )?(?:запрос|(?:промп?т|prompt)|\bтз\b)|(?:улучш|сформулир|состав|уточн|подготов|сделай|напиш|усил)\w*.{0,36}(?:(?:промп?т|prompt)|формулировк|техническое задание|\bтз\b)|(?:промп?т|prompt) (?:получше|для агента)'),
    ('swarm', r'swarm\b|св[оа]рм\b'),
    ('arena', r'(?:через|запусти|в|используй|давай)\s+(?:арен[уеа]|arena)\b'),
    ('figure-it-out', r'figure[- ]?it[- ]?out\b|фигур[- ]?ит[- ]?аут'),
    ('automate-me', r'automate[- ]?me\b|автомейт[- ]?ми'),
    ('blast-radius', r'бласт[- ]?радиус\w*|blast[- ]?radius\b|что (?:еще )?(?:может сломаться|заденет|затронет)|радиус (?:изменений|поражения)|оцен\w* влияние (?:прав|измен)'),
    ('in-your-own-words', r'(?:скажи|перескажи|повтори|объясни).{0,35}своими словами|как ты (?:меня |это )?понял'),
    ('recall', r'\bрикол\w*|\bрекол\w*|\brecall\b|вспомни.{0,48}(?:вчера|недел|прошл|делал|обсужд|проект)|восстанови контекст'),
    ('ketchup', r'кетчуп\w*|ketchup\b|введи (?:меня )?в курс дела|что (?:я пропустил|изменилось пока|сделано за это время)|что у нас по статусу'),
    ('teach', r'научи меня|объясни (?:мне )?(?:с нуля|как новичку|простыми словами|на пальцах)|разжуй'),
    ('unslop', r'анслоп\w*|unslop\w*|убери (?:из текста )?(?:воду|канцелярит|нейросет)|сделай текст (?:живым|человеч)|очеловечь'),
    ('technical-writing', r'(?:напиши|обнови|составь|подготовь).{0,25}(?:документац|инструкцию|readme|ридми|руководство)'),
    ('tdd', r'(?:через|по) (?:tdd|тдд)\b|начни с (?:падающего )?теста|напиши (?:сначала )?(?:регрессионный|падающий) тест'),
    ('architect', r'архитект\b|architect\b|продум\w*.{0,22}архитектур|спроектируй (?:архитектур|систем|решен|сервис)|предложи архитектур'),
]

_DEV_WHY_SIGNAL = re.compile(
    r'\b(?:в проде|в коде|в проекте|в боте|в репо|в сервисе|падает|крашится|ломается|ошибк\w*|баг\w*|тест\w*|api|sql|docker|webhook|websocket|pr|git|сервер\w*|бэкенд\w*|фронтенд\w*)\b'
)
_PROJECT_HOW_SIGNAL = re.compile(
    r'\b(?:у нас|в проекте|в коде|в репо|в сервисе|в боте|в приложении|в модуле|в файле)\b'
)


def readonly(text):
    t = text.casefold().replace('ё', 'е')
    return re.search(
        r'(?:без (?:изменений|правок|реализации|кода)|'
        r'(?:только|просто|сначала) (?:изучи|посмотри|объясни|проверь|анализ|план|скажи|подскажи|покажи|найди|разберись)|'
        r'(?:не|ничего не|пока не) (?:меняй|правь|вноси|трогай|реализуй|пиши код|исправляй)|'
        r'код (?:пока )?не (?:трогай|меняй|правь))',
        t,
    )


def quick(text):
    if not text or len(text) > 1800:
        return ''
    t = text.casefold().replace('ё', 'е').strip()
    if re.search(r'(?:^[/$@]|<\||\x60\x60\x60|ничего не делай|не надо делать|без (?:скилл|pstack)|не используй (?:скилл|pstack))', t):
        return ''
    if re.fullmatch(r'(?:да|нет|ладно|окей|ок|все ок|все хорошо|спасибо|понял|понятно|привет|отлично|давай|хорошо|продолжай|супер|ага|угу|отмени|отменить|[\W_])+', t):
        return ''
    if re.search(r'\b(?:не (?:делай|проводи) (?:ревью|review|анализ)|не (?:проверяй|смотри) (?:pr|pull request|пулл?[- ]?реквест))\b', t):
        return ''
    skip_meta = bool(re.search(r'\b(?:не (?:нужно |надо )?|ничего не |без )(?:переформулир|переосмысл|улучш|перепис|перепиш|делай рефрейм)', t))
    if not skip_meta:
        for skill, pattern in DIRECT:
            if re.search(r'\b(?:' + pattern + ')', t):
                if skill in ('technical-writing', 'tdd') and readonly(t):
                    return ''
                if skill == 'reframe' and re.search(r'\bбез профессиональн\w* термин', t):
                    continue
                if skill == 'sharpen' and re.search(r'(?:prompt_gen|системн\w* (?:промп?т|prompt)|system prompt|\.\w{2,4}\b|в коде|в файле)', t):
                    continue
                return skill
    if re.search(r'^(?:пожалуйста[, ]+|давай[, ]+)*(?:посмотри|проверь|отревьюй|сделай|проведи|разнеси)?\s*(?:ревью|review|code review)?\b.{0,65}\b(?:pr|pull request\w*|пулл?[- ]?реквест\w*|пиар)\b', t) and not re.search(r'\b(?:смержи|влей|исправь|почини|задеплой|внеси)\b', t):
        return 'interrogate'
    if re.search(r'^(?:почему|выясни[, ]+почему|разберись[, ]+почему)\b', t) and _DEV_WHY_SIGNAL.search(t) and not re.search(r'\b(?:исправь|почини|поправь|реализуй|сделай)\b', t):
        return 'why'
    if (
        re.search(r'^(?:ну[, ]+|давай[, ]+|пожалуйста[, ]+)*(?:добавь|добавим|почини|поправь|реализуй|исправь|внедри|обнови|отрефактори|интегрируй|задеплой)\b', t)
        and not readonly(t)
        and not re.search(r'\b(?:ревью|review|промпт\w*|prompt\w*|план\w*|обзор\w*|аудит\w*|архитектур\w*|исследован\w*|оценк\w*|разбор\w*|сравнен\w*|формулировк\w*|письм\w*|текст\w*|спис\w*|таблиц\w*|выжимк\w*|саммари|перевод\w*)\b', t)
    ):
        return 'poteto-mode'
    if re.search(r'^(?:объясни[, ]+|расскажи[, ]+)?(?:как .*(?:работает|устроен)|где .*(?:лежит|находится|хранится))', t) and _PROJECT_HOW_SIGNAL.search(t):
        return 'how'
    return None


def warmup(editor):
    from mlx_lm.models.cache import make_prompt_cache
    import mlx.core as mx
    if hasattr(editor, 'voice_cache'):
        return

    def tokens(t):
        ids = editor.tok.apply_chat_template([dict(role='system', content=SYSTEM), dict(role='user', content=t)], tokenize=True, add_generation_prompt=True, enable_thinking=False)
        return getattr(ids, 'input_ids', ids)

    a, b = tokens('Я'), tokens('A')
    n = next(i for i, (x, y) in enumerate(zip(a, b)) if x != y)
    cache = make_prompt_cache(editor.model)
    editor.model(mx.array([a[:n]]), cache=cache)
    mx.eval([c.state for c in cache])
    editor.voice_cache = (a[:n], cache)


def classify(text, editor):
    import mlx.core as mx

    def tokens(t):
        ids = editor.tok.apply_chat_template([dict(role='system', content=SYSTEM), dict(role='user', content=t)], tokenize=True, add_generation_prompt=True, enable_thinking=False)
        return getattr(ids, 'input_ids', ids)

    if not hasattr(editor, 'voice_cache'):
        warmup(editor)
    prefix, cache = editor.voice_cache
    ids = tokens(text)
    if ids[:len(prefix)] != prefix:
        return ''
    h = editor.model.model(mx.array([ids[len(prefix):]]), cache=deepcopy(cache))
    logits = editor._head(h[:, -1:, :])
    answer = editor.tok.decode([int(mx.argmax(logits[0, 0]).item())]).strip()
    if answer not in tuple('1234567'):
        return ''
    result = ROUTES[int(answer)]
    t = text.casefold().replace('ё', 'е')
    if result == 'poteto-mode' and readonly(t):
        return ''
    if result in ('sharpen', 'reframe') and re.search(r'\b(?:не (?:нужно |надо )?|ничего не |без )(?:переформулир|переосмысл|улучш|перепиш|делай рефрейм)', t):
        return ''
    if result == 'interrogate' and re.search(r'\bне (?:делай|проводи) (?:ревью|review|анализ)\b', t):
        return ''
    return result
