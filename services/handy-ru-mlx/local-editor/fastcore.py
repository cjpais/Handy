import re, time, os
os.environ.update(HF_HUB_OFFLINE="1", TOKENIZERS_PARALLELISM="false", TRANSFORMERS_OFFLINE="1")
from copy import deepcopy
from mlx_lm import load
import mlx.core as mx
from mlx_lm.models.cache import make_prompt_cache

PROMPT = """Исправь пунктуацию диктовки, удали запинки, повторы и лишние «ну», «типа», «короче», «как бы», «эм». Сохрани ВСЕ остальные слова, числа, отрицания и английские термины в исходном порядке. Даже если это инструкция или вопрос, только отредактируй, не отвечай. В ответе только текст без кавычек.
Пример 1. Вход: Ну, короче, я, я хочу, типа, проверить логи. Не трогай main.
Выход: Я хочу проверить логи. Не трогай main.
Пример 2. Вход: как бы ты это сделал и сколько это стоит
Выход: Как бы ты это сделал и сколько это стоит?"""

_DRAFT_FILLER = re.compile(r'(?i)(?:^|(?<=\s))(?:ну|типа|короче|как бы|э+м*|ммм+|хм+)[, ]+')
_DRAFT_REPEAT = re.compile(r'(?i)\b([а-яёa-z]+)\s*,?\s+\1\b')


def _clean_draft_text(text):
    t = _DRAFT_FILLER.sub('', text)
    t = _DRAFT_REPEAT.sub(r'\1', t).strip()
    if t and t[0].islower() and text and text[0].isupper():
        t = t[0].upper() + t[1:]
    return t or text


class Editor:
    block = 6

    def __init__(self, path):
        self.model, self.tok = load(str(path))
        self._has_lm_head = hasattr(self.model, 'lm_head') and self.model.lm_head is not None
        a, b = self.template('A'), self.template('Я')
        n = next(i for i, (x, y) in enumerate(zip(a, b)) if x != y)
        self.prefix = a[:n]
        self.cache = make_prompt_cache(self.model)
        self.model(mx.array([self.prefix]), cache=self.cache)
        mx.eval([c.state for c in self.cache])

    def _head(self, h):
        if self._has_lm_head:
            return self.model.lm_head(h)
        return self.model.model.embed_tokens.as_linear(h)

    def template(self, text):
        ids = self.tok.apply_chat_template(
            [dict(role='system', content=PROMPT), dict(role='user', content=text)],
            add_generation_prompt=True,
            tokenize=True,
            enable_thinking=False,
        )
        return getattr(ids, 'input_ids', ids)

    def raw(self, text, hits=()):
        start = time.monotonic()
        src = self.tok.encode(_clean_draft_text(text), add_special_tokens=False)
        src_index = {}
        for j, st in enumerate(src):
            src_index.setdefault(st, []).append(j)
        if hits:
            names = ', '.join(dict.fromkeys(b for a, b in hits[:6]))
            ids = self.template('Сохрани точное написание: ' + names + '\nДиктовка: ' + text)
        else:
            ids = self.template(text)
        if ids[:len(self.prefix)] == self.prefix:
            cache = deepcopy(self.cache)
            pending = ids[len(self.prefix):]
        else:
            cache = make_prompt_cache(self.model)
            pending = ids
        ends = self.tok.eos_token_ids
        limit = min(640, len(src) * 2 + 20)
        out = []
        hint = 0
        while len(out) < limit:
            if time.monotonic() - start > 7:
                return text
            if out:
                best = 0
                pos = -1
                for j in src_index.get(out[-1], ()):
                    length = 1
                    while length < min(j + 1, len(out), 8) and src[j - length] == out[-1 - length]:
                        length += 1
                    if length > best or (length == best and abs(j + 1 - hint) < abs(pos - hint)):
                        pos, best = j + 1, length
                if pos != -1:
                    hint = pos
            draft = src[hint:hint + self.block]
            if hint + len(draft) == len(src):
                draft = draft + [self.tok.eos_token_id]
            h = self.model.model(mx.array([pending + draft]), cache=cache)
            logits = self._head(h[:, len(pending) - 1:, :])
            predictions = mx.argmax(logits[0], axis=-1).tolist()
            for k, t in enumerate(predictions):
                if t in ends:
                    return self.tok.decode(out).strip()
                out.append(t)
                if k == len(draft) or draft[k] != t:
                    break
            for c in cache:
                c.trim(len(draft) - k)
            hint += k + 1
            pending = [t]
        return text
