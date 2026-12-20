"""Local phrase pairs. Never persist examples, field contents or audio."""
import re,json,os,sys,time,contextlib,fcntl
from pathlib import Path
root=Path(__file__).resolve().parent
db=root/'personal.json'
socket_path=str(root/'learn.sock')
secret=re.compile(r'(?i)(?:парол|пасворд|ключ доступа|код подтверждения|код из смс|токен|секрет|passw|api[ _-]?key|bearer|secret|seed phrase|private key|sk-|gh[pousr]_|https?://|@|\d{5}|[a-zA-Z0-9_+-]{32})')
word=r"[A-Za-zА-ЯЁа-яё]+(?:[-.][A-Za-zА-ЯЁа-яё]+)*"
risk=re.compile(r'(?i)\b(?:не|ни|нет|да|ли|или|и|без|нельзя|никогда|никто|только|кроме|до|после|вместо|все|всё|стоп|main|master|dev|prod|production|staging|true|false|not|no|yes|delete|drop|push|force|reset|remove|rm|(?:удал|отмен|сотр|публику|выключ|включ|запрет|разреш|плат|перевед|запуст|отправ|слей|смёрж|смерж|добав|запуш|меня|останов|сохран)\w*)\b')
def valid(a,b):
 return (a!=b and all(2<=len(x)<=44 and re.fullmatch(word+'(?: '+word+'){0,3}',x) and not secret.search(x) and not risk.search(x) and not re.search('[a-zA-Z]{22}',x) for x in (a,b)))
def read():
 try:return json.loads(db.read_text())
 except FileNotFoundError:return dict(enabled=True,rules=[])
def write(d):
 tmp=db.with_suffix('.new')
 with tmp.open('w') as f:json.dump(d,f,ensure_ascii=False,indent=1)
 tmp.replace(db)
def active(d):
 return [r for r in d['rules'] if r['state']=='active' and valid(r['a'],r['b'])] if d.get('enabled') else []
def cycle(d,a,b):
 return any(re.search(r'(?i)(?<!\w)'+re.escape(t)+r'(?!\w)',u) for r in d['rules'] if r['state']=='active' and r['a'].casefold()!=a.casefold() for t,u in [(a,r['b']),(r['a'],b)])
def apply(s,d=None):
 try:
  if d is None:d=read()
  rules={r['a'].casefold():r['b'] for r in active(d)}
  if not rules or secret.search(s) or s.startswith(('git ','$ ','/')):return s,[]
  found=[]
  def sub(m):
   if not m[1]:return m[0]
   b=rules[m[1].casefold()]
   found.append((m[1],b))
   return b
  rx=r'```[\s\S]*?```|`[^`\n]*`|\S*[/@=]\S*|(?<![\w./#-])('+'|'.join(map(re.escape,sorted(rules,key=len,reverse=True)))+r')(?![\w/-]|\.\w)'
  return re.sub(rx,sub,s,flags=re.I),found
 except Exception:return s,[]
def observe(old,new,d):
 if not d['enabled'] or not old or not new or max(len(old),len(new))>700 or secret.search(old+' '+new):return
 import difflib
 if any(x in old+new for x in ('`','/','=','\n','•','*','<','>')):return
 parts=lambda s:re.findall(word+r'|\d+|[^\s]',s)
 x,y=map(parts,(old,new))
 changes=[v for v in difflib.SequenceMatcher(None,x,y,autojunk=False).get_opcodes() if v[0]!='equal']
 if len(changes)!=1:return
 tag,i,j,k,l=changes[0]
 if tag!='replace' or min(i+len(x)-j,k+len(y)-l)<2:return
 a,b=' '.join(x[i:j]),' '.join(y[k:l])
 if not valid(a,b) or a not in old or b not in new:return
 if any(r['state']=='active' and r['b'].casefold()==a.casefold() for r in d['rules']):return
 r=next((r for r in d['rules'] if r['a'].casefold()==a.casefold() and r['b']==b),None)
 if not r:
  if len(d['rules'])>=300:return
  r=dict(a=a,b=b,n=0,state='pending')
  d['rules'].append(r)
 r['n']+=1
 same=[p for p in d['rules'] if p['a'].casefold()==a.casefold()]
 # Only repeated technical spellings qualify for unattended changes.
 tech=re.search('[а-яё]',a,re.I) and re.fullmatch('[a-zA-Z][a-zA-Z .-]{1,38}',b)
 if r['n']>=3 and tech and len(same)==1 and not cycle(d,a,b) and r['state']=='pending':r['state']='active'
def notify(s):
 try:
  if not os.path.exists(socket_path):return
  import socket
  if len(s)>700 or secret.search(s) or '\n' in s or len(s.split())<3:s=''
  with socket.socket(socket.AF_UNIX,socket.SOCK_DGRAM) as sock:
   sock.setblocking(False);sock.sendto(('H1:'+s).encode(),socket_path)
 except OSError:pass
def change(req):
 os.umask(0o077)
 with (root/'personal.lock').open('a') as lock:
  fcntl.flock(lock,fcntl.LOCK_EX)
  d=read();op=req['op']
  if op=='observe':observe(req['old'],req['new'],d)
  elif op=='toggle':d['enabled']=not d['enabled']
  elif op=='clear':d['rules']=[]
  else:
   a,b=req['a'].strip(),req['b'].strip()
   if op=='delete':d['rules']=[r for r in d['rules'] if (r['a'],r['b'])!=(a,b)]
   elif op=='approve':
    if not valid(a,b) or cycle(d,a,b):return False
    d['rules']=[r for r in d['rules'] if r['a'].casefold()!=a.casefold()]
    d['rules'].append(dict(a=a,b=b,n=0,state='active'))
   else:return False
  if d!=read():write(d)
 return True
if __name__=='__main__':
 sys.exit(0 if change(json.load(sys.stdin)) else 1)
