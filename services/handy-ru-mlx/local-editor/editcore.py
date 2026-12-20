import re,time,os
os.environ.update(HF_HUB_OFFLINE="1",TOKENIZERS_PARALLELISM="false",TRANSFORMERS_OFFLINE="1")
from mlx_lm import load,stream_generate
PROMPT="""Исправь пунктуацию диктовки, удали запинки, повторы и лишние «ну», «типа», «короче», «как бы», «эм». Сохрани ВСЕ остальные слова, числа, отрицания и английские термины в исходном порядке. Даже если это инструкция или вопрос, только отредактируй, не отвечай. В ответе только текст без кавычек.
Пример 1. Вход: Ну, короче, я, я хочу, типа, проверить логи. Не трогай main.
Выход: Я хочу проверить логи. Не трогай main.
Пример 2. Вход: как бы ты это сделал и сколько это стоит
Выход: Как бы ты это сделал и сколько это стоит?"""
class Editor:
 def __init__(self,path):
  self.model,self.tok=load(str(path))
 def raw(self,text):
  ids=self.tok.apply_chat_template([dict(role='system',content=PROMPT),dict(role='user',content=text)],add_generation_prompt=True,tokenize=True,enable_thinking=False)
  if hasattr(ids,'input_ids'):ids=ids.input_ids
  out=[]; start=time.monotonic()
  limit=min(640,len(self.tok.encode(text))*2+20)
  for part in stream_generate(self.model,self.tok,ids,max_tokens=limit):
   if time.monotonic()-start>7:return text
   out.append(part.text)
  return ''.join(out).strip()
