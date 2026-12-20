import re

# Permit punctuation, Russian capitalization, ё/е normalization, and filler/repeat removal.
_FILLER_SIG = re.compile(
    r'(?i)(?:\b(?:э+м+|э{2,}|ну|ммм+|типа|короче)\b|\bкак бы\b(?!\s+(?:ты|вы|я|мы|он|она|они|это|тут|здесь|там|ни|не)\b))'
)
_REPEAT_SIG = re.compile(r'(?i)\b([а-яёa-z]{1,16})\s*,?\s+\1\b')
_Q_WORDS = re.compile(
    r'(?i)\b(как|кто|почему|зачем|где|сколько|ли|можно|можем|можешь|что|когда|какой|какая|какое|какие|каких|какую|куда|откуда|кому|кого|чем|стоит|есть|будет|будем|нужно|надо|получится|разве|неужели|нормально)\b'
)


def signature(s):
    s = _FILLER_SIG.sub(' ', s)
    s = re.sub(r'(?i)(^|[.!?]\s+)о,\s+', r'\1', s)
    s = _REPEAT_SIG.sub(r'\1', s)
    s = s.lower().replace('ё', 'е')
    return re.findall(r'\d+(?:[.,:]\d+)*|[\w]+|[^\s.,!?:;—–-]', s)


def safe(a, b):
    if not b or signature(a) != signature(b):
        return False
    for pat in (
        r'`[^`]*`|«[^»]*»|"[^"]*"',
        r'https?://\S+|\b[\w/-]+(?:\.[\w/-]+)+\b',
        r'[-+−]?\d+(?:[.,:]\d+)*%?',
        r'[\w-]+@[\w.-]+',
        r'\n+',
    ):
        if re.findall(pat, a) != re.findall(pat, b):
            return False
    if a.count('?') > b.count('?') or (b.count('?') > a.count('?') and not _Q_WORDS.search(a)):
        return False
    if re.search(r'(?i)\b(нет|да|не|нельзя|ни|только|без|кроме)\b', a):
        pat = r'(?i)\b(?:не|ни|нет|да|только|нельзя|без|кроме)\b'
        if re.findall(pat, a.lower()) != re.findall(pat, b.lower()):
            return False
    return True


def checked(a, b):
    if not safe(a, b):
        return a
    if re.match(r'(?i)^(?:короче|ну|типа),\s+[а-яё]', b):
        b = re.sub(r'(?i)^(?:короче|ну|типа),\s+([а-яё])', lambda m: m[1].upper(), b)
    if (
        re.match(r'(?i)^(как|почему|зачем|где|сколько|когда|можно ли|можем|можно|стоит ли|есть ли)\b', b)
        and b[-1].isalnum()
        and not re.search('[.!?]', b)
    ):
        b += '?'
    return b
