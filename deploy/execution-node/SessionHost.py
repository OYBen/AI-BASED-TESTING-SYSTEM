import subprocess as sp,os,socket,secrets,hashlib,pathlib,websocket,time,json,threading,psutil,select
import sys,msvcrt
state=pathlib.Path(os.environ['LOCALAPPDATA'])/'SPECUS'/'SessionHost'
state.mkdir(parents=True,exist_ok=True)
os.chdir(state)
lock=open('owner.lock','a+b')
msvcrt.locking(lock.fileno(),msvcrt.LK_NBLCK,1)
config=json.loads(pathlib.Path('host.json').read_text(encoding='utf-8-sig'))
root=pathlib.Path(config['profileRoot']);exe=pathlib.Path(config['cli'])
profile=root/'app-profile';home=root/'codex-home'
env={k:os.environ[k] for k in ('SystemRoot','WINDIR','PATH','USERPROFILE','LOCALAPPDATA','TEMP','TMP')}
env['CODEX_HOME']=str(home)
if not profile.is_dir() or not home.is_dir():raise SystemExit('unavailable profile')
def endpoint():
 s=socket.socket();s.bind(('127.0.0.1',0));return s,'ws://127.0.0.1:'+str(s.getsockname()[1])
s,url=endpoint();s.close()
token=secrets.token_hex(32)
args=[exe,'app-server','--listen',url,'--ws-auth','capability-token','--ws-token-sha256',hashlib.sha256(token.encode()).hexdigest()]
for op in ['approval_policy="never"','sandbox_mode="read-only"','mcp_servers={}','features.apps=false','features.plugins=false','features.hooks=false','features.memories=false','features.shell_tool=false','features.multi_agent=false','features.goals=false','orchestrator.skills.enabled=false','orchestrator.mcp.enabled=false','include_environment_context=false','include_apps_instructions=false','allow_login_shell=false','mcp_servers.node_repl.enabled=false','web_search="disabled"','project_doc_max_bytes=0','notify=[]']:
 args+=['-c',op]
p=sp.Popen(args,env=env,creationflags=sp.CREATE_NO_WINDOW,stderr=sp.DEVNULL,stdout=sp.DEVNULL)
srv,desk=endpoint();srv.listen();srv.settimeout(1)
logfile=pathlib.Path('timeline.ndjson')
def mark(**v):
 with logfile.open('a',encoding='utf8') as f:f.write(json.dumps(dict(at=time.time(),**v))+'\n')
def peer(c,addr):
 try:
  proc=next(psutil.Process(t.pid) for t in psutil.net_connections('tcp') if t.laddr==addr and t.raddr==c.getsockname() and t.pid)
  if pathlib.Path(proc.exe())!=exe.parent.parent/'ChatGPT.exe' or not any(str(profile).lower() in ' '.join(t.cmdline()).lower() for t in [proc]+proc.parents() if t.name().lower()=='chatgpt.exe'):return
  b=c.recv(16384)
  if not b.startswith(b'GET / HTTP') or b'\r\n\r\n' not in b or b'authorization:' in b.lower():return
  n=socket.create_connection(('127.0.0.1',int(url.split(':')[-1])),timeout=4)
  n.sendall(b.replace(b'\r\n',b'\r\nAuthorization: Bearer '+token.encode()+b'\r\n',1))
  n.settimeout(None);mark(peer=proc.pid)
  while True:
   for a in select.select([n,c],[],[],10)[0]:
    block=a.recv(65536)
    if not block:return
    if a is n and block.startswith(b'HTTP/'):mark(code=block.split()[1].decode())
    (c if a is n else n).sendall(block)
 except Exception as e:mark(error=type(e).__name__)
 finally:c.close()
def launch():
 for other in psutil.process_iter(['name','cmdline']):
  if other.info['name']=='ChatGPT.exe' and str(profile).lower() in ' '.join(other.info['cmdline'] or []).lower():return
 env2=dict({k:v for k,v in os.environ.items() if k in ['APPDATA','PROGRAMDATA','ProgramData','USERNAME','USERDOMAIN','PROGRAMFILES','ProgramFiles','HOMEDRIVE','HOMEPATH']},**env,CODEX_ELECTRON_USER_DATA_PATH=str(profile),CODEX_APP_SERVER_WS_URL=desk)
 si=sp.STARTUPINFO();si.dwFlags=sp.STARTF_USESHOWWINDOW;si.wShowWindow=4
 app=sp.Popen([exe.parent.parent/'ChatGPT.exe','--user-data-dir='+str(profile)],env=env2,startupinfo=si,stdout=sp.DEVNULL,stderr=sp.DEVNULL)
 mark(launched=app.pid,host=p.pid)
def probe():
 w=websocket.create_connection(url,header=['Authorization: Bearer '+token],suppress_origin=True,timeout=40)
 def call(id,name,params):
  w.send(json.dumps(dict(id=id,method=name,params=params)))
  while True:
   msg=json.loads(w.recv())
   if msg.get('id')==id:return msg['result']
 call(1,'initialize',{'clientInfo':{'name':'specus_visibility','version':'1'}})
 w.send(json.dumps({'method':'initialized','params':{}}))
 account=(call(2,'account/read',{'refreshToken':False}).get('account') or {}).get('type')
 mark(account=account)
 if account!='chatgpt':raise RuntimeError('login required')
 w.close()
import ctypes as ct
from ctypes import wintypes as wt
class Blob(ct.Structure):
    _fields_=[('size',wt.DWORD),('data',ct.c_void_p)]
def protected(data,encrypt):
    out=Blob();b=ct.create_string_buffer(data);src=Blob(len(data),ct.addressof(b))
    fn=ct.windll.crypt32.CryptProtectData if encrypt else ct.windll.crypt32.CryptUnprotectData
    if not fn(ct.byref(src),None,None,None,None,1,ct.byref(out)):raise OSError("profile unavailable")
    try:return ct.string_at(out.data,out.size)
    finally:ct.windll.kernel32.LocalFree(ct.c_void_p(out.data))

try:
 time.sleep(1);probe()
 record={'pid':p.pid,'url':url,'token':token,'exe':str(exe),'started':psutil.Process(p.pid).create_time()}
 pathlib.Path('link.new').write_bytes(protected(json.dumps(record).encode(),True))
 os.replace('link.new','link.bin')
 launch()
 while p.poll()==None and not pathlib.Path('finish').exists():
  if pathlib.Path('reopen').exists():pathlib.Path('reopen').unlink();launch()
  try:c,addr=srv.accept()
  except socket.timeout:continue
  threading.Thread(target=peer,args=(c,addr),daemon=True).start()
finally:
 srv.close()
 pathlib.Path('link.bin').unlink(missing_ok=True)
 if p.poll()==None:p.terminate();p.wait()

