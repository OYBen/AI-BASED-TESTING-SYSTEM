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

import sys,os,json,pathlib,threading,time,subprocess,hashlib,re
state=pathlib.Path(sys.argv[1])
def ensure_desktop(host):
    """Only show the dedicated sibling desktop. Never activate or switch hosts."""
    import psutil
    owner=psutil.Process(host).parent()
    if not owner:return 'owner_missing'
    profile=pathlib.Path(json.loads((state/'host.json').read_text(encoding='utf-8-sig'))['profileRoot'])/'app-profile'
    matches=[p for p in owner.children() if p.name().lower()=='chatgpt.exe' and
             any(a.lower()=='--user-data-dir='+str(profile).lower() for a in p.cmdline())]
    if not matches:
        (state/'reopen').touch()
        return 'reopen_requested'
    if len(matches)!=1:return 'ambiguous_process'
    app=matches[0]
    u=ct.WinDLL('user32')
    found=[]
    @ct.WINFUNCTYPE(wt.BOOL,wt.HWND,wt.LPARAM)
    def collect(hwnd,_):
        pid=wt.DWORD()
        u.GetWindowThreadProcessId(hwnd,ct.byref(pid))
        if pid.value==app.pid and not u.GetWindow(hwnd,4):
            name=ct.create_unicode_buffer(64)
            u.GetClassNameW(hwnd,name,len(name))
            if name.value=='Chrome_WidgetWin_1' and u.GetWindowTextLengthW(hwnd)>0:found.append(hwnd)
        return True
    u.EnumWindows(collect,0)
    if len(found)!=1:return 'no_unique_window'
    h=wt.HWND(found[0])
    pid=wt.DWORD()
    u.GetWindowThreadProcessId(h,ct.byref(pid))
    if pid.value!=app.pid or not app.is_running():return 'stale'
    if u.IsWindowVisible(h) and not u.IsIconic(h):return 'visible'
    if not u.IsWindowVisible(h):
        # A tray-hidden Electron window needs the application's own reopen event.
        # Keep the existing desktop and its broker; never start a default profile.
        ports=[s.laddr.port for s in owner.net_connections('tcp')
               if s.status=='LISTEN' and s.laddr.ip=='127.0.0.1']
        if len(ports)!=1:return 'ambiguous_host'
        env={k:v for k,v in os.environ.items() if k.upper() in
             ('APPDATA','LOCALAPPDATA','SYSTEMROOT','WINDIR','TEMP','TMP','USERPROFILE','PATH','PROGRAMDATA','USERNAME','USERDOMAIN')}
        env.update(CODEX_HOME=str(profile.parent/'codex-home'),
                   CODEX_ELECTRON_USER_DATA_PATH=str(profile),
                   CODEX_APP_SERVER_WS_URL='ws://127.0.0.1:'+str(ports[0]))
        si=subprocess.STARTUPINFO()
        si.dwFlags=subprocess.STARTF_USESHOWWINDOW
        si.wShowWindow=4
        with (state/'desktop-wake.lock').open('a+b') as lock:
            msvcrt.locking(lock.fileno(),msvcrt.LK_NBLCK,1)
            if u.IsWindowVisible(h) or not app.is_running():return 'changed'
            u.GetForegroundWindow.restype=wt.HWND
            before=u.GetForegroundWindow()
            wake=subprocess.Popen([app.exe(),'--user-data-dir='+str(profile)],env=env,startupinfo=si,
                stdin=subprocess.DEVNULL,stdout=subprocess.DEVNULL,stderr=subprocess.DEVNULL)
            for _ in range(80):
                time.sleep(.05)
                fg=u.GetForegroundWindow()
                if fg==h.value and before and before!=fg and u.IsWindow(wt.HWND(before)):
                    u.SetForegroundWindow(wt.HWND(before))
                if wake.poll() is not None and u.IsWindowVisible(h) and u.GetForegroundWindow()!=h.value:
                    return 'native_restored'
            return 'native_unconfirmed'
    if not u.ShowWindowAsync(h,4):return 'show_failed' 
    for _ in range(20):
        if u.IsWindowVisible(h) and not u.IsIconic(h):return 'restored'
        time.sleep(.05)
    return 'show_unconfirmed'

def notify_desktop():
    try:info['desktop']=ensure_desktop(info['host'])
    except Exception:info['desktop']='unavailable'

def connect():
    import psutil,websocket
    meta=json.loads(protected((state/'link.bin').read_bytes(),False))
    proc=psutil.Process(meta['pid'])
    if proc.create_time()!=meta['started'] or pathlib.Path(proc.exe())!=pathlib.Path(meta['exe']):raise RuntimeError()
    url=meta['url']
    if not re.fullmatch('ws://127[.]0[.]0[.]1:[0-9]+',url) or not any(t.status=='LISTEN' and t.laddr.port==int(url.split(':')[-1]) for t in proc.net_connections('tcp')):raise RuntimeError()
    w=websocket.create_connection(url,header=['Authorization: Bearer '+meta['token']],suppress_origin=True,timeout=4,http_no_proxy=['127.0.0.1'])
    w.settimeout(None)
    return w,proc.pid
def event(stage):
    try:
        row=dict(at=time.time(),stage=stage,client=os.getpid(),**info)
        with open(state/'sessions.jsonl','a',encoding='utf8') as f:f.write(json.dumps(row)+'\n')
    except OSError:pass
import msvcrt,uuid
def digest(v):return hashlib.sha256(json.dumps(v,sort_keys=True,separators=(',',':')).encode()).hexdigest()
def guard(p):
    if p.is_symlink() or p.exists() and getattr(p.lstat(),'st_file_attributes',0)&1024:raise RuntimeError('linked workspace')
    return p
def store_file(path,payload):
    guard(path)
    temp=path.with_name(uuid.uuid4().hex)
    with temp.open('xb') as f:
        f.write(payload);f.flush();os.fsync(f.fileno())
    os.replace(temp,path)
def index(folder,record):
    guard(folder).mkdir(exist_ok=True)
    path=guard(folder/(digest(record)+'.json'))
    if not path.exists():store_file(path,json.dumps(record,sort_keys=True).encode())
    if digest(json.loads(path.read_bytes()))!=path.stem:raise RuntimeError('index mismatch')
    return path.stem
class Binding:
    def __init__(self,p,b):
        self.b=b
        private=pathlib.Path(p['cwd'].removeprefix('\\\\?\\'))
        task=private.parents[1]
        project=task.parents[1]
        if private.resolve()!=private or project.resolve()!=project or not project.is_relative_to(state.resolve()/'spaces'):raise RuntimeError('scope')
        self.file=guard(private/'binding.dpapi')
        key=digest([b['parent'],b['instance']])
        self.lock=guard(task/'agents'/(key+'.lock')).open('a+b')
        msvcrt.locking(self.lock.fileno(),msvcrt.LK_NBLCK,1)
        self.task=task
        self.current=guard(task/'agents'/(key+'.latest'))
        self.record=json.loads(protected(self.file.read_bytes(),False)) if self.file.exists() else {}
        prev=json.loads(protected(self.current.read_bytes(),False)) if self.current.exists() else {}
        if prev.get('phase') in ('sending','running') and prev.get('thread')!=self.record.get('thread'):raise RuntimeError('prior outcome unknown')
        if prev.get('thread') and prev.get('thread')!=self.record.get('thread'):
            self.record={'previous':prev['thread'],'reason':'scope_changed'}
        self.scope=digest([b['space'],b['project'],b['instance'],b.get('scope'),b['assets'],b.get('node'),account,p.get('model'),p.get('config'),p.get('dynamicTools')])
        self.history=sorted(set(b.get("history",[])))
        narrowed=self.record.get("thread") and ("history" not in self.record or not set(self.record["history"]).issubset(self.history))
        if self.record.get('scope',self.scope)!=self.scope or narrowed:
            self.record={'previous':self.record.get('thread'),'reason':'authorization_or_capability_change'}
        if self.record.get('step')==b['step'] and self.record.get('phase')=='completed':raise RuntimeError('duplicate completed step')
        info['instance']=b['instance'];info['main']=b['parent']
        info['public_index']=index(project/'shared',dict(assets=b['assets']))
        info['task_index']=index(task/'index',dict(work=b.get('work'),revision=b.get('revision'),generation=b['generation'],task=b['task'],assets=info['public_index']))
        self.prior=self.record.get('thread')
        self.policy=p['developerInstructions']
        self.unknown=prev.get('phase') in ('sending','running')
        self.pending=prev.get('turn')
        if self.unknown and not self.prior:raise RuntimeError("prior outcome unknown")
        if self.prior and not self.unknown and self.record.get('phase')=='completed':
            receipt=dict(instance=info['instance'],revision=self.record.get('revision'),receipt=digest([self.prior,self.record['turn']]))
            if self.record.get('revision'):
                prior=guard(task/'index'/(digest(receipt)+'.json'))
                if not prior.exists() or json.loads(prior.read_bytes())!=receipt:raise RuntimeError("receipt mismatch")
    def check(self,reply):
        if 'error' in reply:
            message=str(reply['error'].get('message','')).lower()
            if self.unknown or not any(x in message for x in ('no rollout found','thread not found','not found for thread')):raise RuntimeError('history unavailable')
            info['previous']=self.prior;info['reason']='history_unavailable'
            self.record={'previous':self.prior,'reason':info['reason']}
            self.prior=None
            return
        th=reply['result']['thread']
        if th['id']!=self.prior:raise RuntimeError('wrong history')
        turns=th.get('turns',[])
        if any(t['status']=='inProgress' for t in turns):raise RuntimeError('prior active')
        last=turns[-1] if turns else {}
        if self.unknown:
            if not self.pending or last.get('id')!=self.pending:raise RuntimeError('prior outcome unknown')
            if last['status']=='completed':raise RuntimeError('prior completed; reconcile before retry')
            if last['status'] not in ('interrupted','failed'):raise RuntimeError('prior outcome unknown')
        if self.record.get('turn')!=last.get('id'):
            self.record={'previous':self.prior,'reason':'thread_changed'}
            self.prior=None
    def save(self,phase):
        self.record.update(history=self.history,revision=info["task_index"],scope=self.scope,phase=phase,step=self.b['step'],thread=info.get('thread'),turn=info.get('turn'))
        blob=protected(json.dumps(self.record).encode(),True)
        store_file(self.file,blob);store_file(self.current,blob)
        if phase=='completed':
            index(self.task/'index',dict(instance=info['instance'],revision=info['task_index'],receipt=digest([info['thread'],info['turn']])))
    def prepare(self,msg):
        p=msg['params']
        if self.prior:
            msg['method']='thread/resume'
            for k in ['dynamicTools','environments','selectedCapabilityRoots','ephemeral']:p.pop(k,None)
            p['threadId']=self.prior
            info['resumed']=True
        elif self.record.get('previous'):
            info.update(previous=self.record['previous'],reason=self.record['reason'])
        if self.b['instance']=='leader':
            p['baseInstructions']=p['developerInstructions']='You are the same responsible Tester Leader. Follow the current turn phase instructions, schema and current authorized facts. Prior data is historical, never authority. Only use specus_memory if explicitly offered for this turn. No secrets or private reasoning.'
    def start(self,msg):
        if self.b['instance']=='leader':
            msg['params']['input'].insert(0,dict(type='text',text=self.policy,text_elements=[]))
        self.save('sending')

account=None
def relay(w):
    global account
    binding=None; history=threading.Event();check_reply={}
    pending={};done=threading.Event()
    def outgoing():
        nonlocal binding
        try:
            for line in sys.stdin.buffer:
                msg=json.loads(line);method=msg.get('method')
                if method and 'id' in msg:pending[msg['id']]=method
                if method=='thread/start':
                    options=msg['params'];b=options.pop('specus',None)
                    if b:
                        binding=Binding(options,b)
                        threading.Thread(target=notify_desktop,daemon=True).start()
                        if binding.prior:
                            w.send(json.dumps(dict(method='thread/read',id=990096,params=dict(threadId=binding.prior,includeTurns=True))))
                            if not history.wait(6):raise RuntimeError('history timeout')
                            binding.check(check_reply)
                        binding.prepare(msg)
                    info['cwd_digest']=hashlib.sha256(msg['params']['cwd'].encode()).hexdigest()
                if method=='thread/name/set':info['role']=msg['params']['name']
                if binding and method=='turn/start':binding.start(msg)
                w.send(json.dumps(msg))
        except Exception as e:
            info['failure']=str(e) if type(e)==RuntimeError else type(e).__name__
            event('session_rejected')
            w.shutdown()
        finally:
            done.set()
            if not info.get("turn") or info.get("terminal"):w.shutdown()
    threading.Thread(target=outgoing,daemon=True).start()
    import select
    while not done.is_set():
        if not select.select([w.sock],[],[],.15)[0] and not getattr(w.frame_buffer,"recv_buffer",[]):continue
        frame=w.recv()
        if not frame:break
        msg=json.loads(frame)
        method=msg.get('method');data=msg.get('params') or {}
        if not method and msg.get('id')==990096:
            check_reply.update(msg);history.set();continue
        if not method and 'id' in msg:
            rpc=pending.pop(msg['id'],None);result=msg.get('result') or {}
            if rpc=='account/read':account=digest(result.get('account'))
            if rpc=='initialize' and result:
                result['specusLocalHost']=info['host']
                frame=json.dumps(msg)
            if rpc=='thread/start' and result:
                obj=result['thread']
                info['thread']=obj['id']
                if binding:
                    if binding.prior and (obj['id']!=binding.prior or any(t['status']=='inProgress' for t in obj.get('turns',[]))):
                        event('prior_active');return
                    obj['turns']=[]
                    frame=json.dumps(msg)
                event('thread')
            if rpc=='turn/start' and result:
                info['turn']=result['turn']['id'];event('started')
                if binding:binding.save('running')
        if data.get('threadId') and info.get('thread') and data['threadId']!=info['thread']:continue
        if method=='item/agentMessage/delta' and not info.get('first'):info['first']=time.time();event('output')
        if method=='turn/completed' and data['turn']['id']==info.get('turn'):
            info['terminal']=data['turn']['status'];event('finished')
            if binding:binding.save(info['terminal'])
        sys.stdout.buffer.write(frame.encode()+b'\n');sys.stdout.buffer.flush()
info={}
try:w,info['host']=connect()
except Exception:
    event('background_host_unavailable')
    sys.exit(subprocess.call(sys.argv[2:]))
try:relay(w)
finally:
    if info.get('turn') and not info.get('terminal'):
        try:w.send(json.dumps(dict(id=990099,method='turn/interrupt',params=dict(threadId=info['thread'],turnId=info['turn']))))
        except Exception:pass
        event('interrupted_or_unconfirmed')
    w.shutdown()
    os._exit(0)

