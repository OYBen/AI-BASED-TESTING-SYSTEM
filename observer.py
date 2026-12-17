import os,sys,time,json,sqlite3,uuid,hashlib
from pathlib import Path
sys.path.insert(0,str(Path(__file__).resolve().parent))
import insight as i
from insight import H,dump,now
version=hashlib.sha256(Path(__file__).read_bytes()).hexdigest()
instance='platform-inspector-'+uuid.uuid4().hex
db=sqlite3.connect(i.home/'inspector.sqlite',timeout=4)
db.executescript("""create table if not exists checkpoints(space primary key,mark,stamp,instance,summary);
create table if not exists seen(space,key,digest,instance,stamp,primary key(space,key,digest));
create table if not exists journal(space,mark,instance,stamp,freeze,primary key(space,mark));""")
def collect(b,s):
 rows=i.snapshot(b,s,0,now())
 links={}
 for v in b.execute("""select a.receipt_id,e.id,e.case_id,e.task_id,e.event_type,e.stage,e.kind,e.generation,e.config_version
 from agent_observation_events e join trusted_channel_intake_authority a using(intake_key)
 where e.workspace_id=? order by e.id""",(s,)):
  k=str(v[0])
  if k in rows:links.setdefault(k,[]).append(list(v)[1:])
 return rows,links,H([version,rows,links])
def scan(s,origin):
 b=i.source()
 try:rows,links,mark=collect(b,s)
 finally:b.close()
 prev=db.execute('select mark,stamp,instance,summary from checkpoints where space=?',(s,)).fetchone()
 stamp=now()
 if prev and prev[0]==mark and prev[2]==instance:
  with db:db.execute('update checkpoints set stamp=? where space=?',(stamp,s))
  return
 seen=set();signals=[];waiting={};gaps=0;unassigned=0;changed=[]
 for k,v in rows.items():
  group=v['group'];events=links.get(k,[])
  if not (v['linked'] or v.get('target') or v['task'] or any(x[1] or x[2] for x in events)):unassigned+=1
  changed.append((s,k,H([v['digest'],events]),instance,stamp))
  def signal(kind,basis,status='疑似',keys=None):
   keys=keys or [k]
   sign=H([s,kind,keys])
   if sign not in seen:
    signals.append(dict(keys=keys,kind=kind,basis=basis,status=status,id=sign,source='program'))
    seen.add(sign)
  if v['state'] in ('failed','reconcile'):signal('处置异常','检查原代次退出与效果对账，排除已接替。')
  if v['managed'] and not v['oid']:
   signal('未见回复','需核对应答义务、投递意图与渠道豁免。','观察中' if v['state'] in ('running','received','applying') else '缺证')
  if v['channel'] in ('failed','unknown'):signal('投递待核','渠道未确认，不自动重投。','缺证')
  if v['ref'] and v.get('target') and v['ref']!=v['target']:signal('关联对象不一致','核实显式对象及多件关系。')
  if '已 读取' in v['reply'] and v['reading']=='registered':signal('回执与读取状态不一致','核实后续读取回执。')
  if v['ref'] or v['linked'] or any(x in v['request'] for x in ('撤回','取消','/test')):waiting.pop(group,None)
  if v.get('target') and group in waiting:
   prior=waiting.pop(group)
   if prior and v.get('prior') and v['state']=='completed' and not v['ref'] and not v['linked'] and '待答' in v['reply'] and '权限' not in v['reply']:
    signal('续办中断','已提供可关联的受理号，未见材料写入。需查当时权限与候选范围。','疑似',[prior,k])
  if v['decision']=='attach' and '请' in v['reply'] and not v['ref']:waiting[group]=None if group in waiting else k
  if any(x[3] in ('leader_declined','request_rework') for x in events):signal('下游退回','需核对交接材料与退回时实际环境。')
  if not events:gaps+=1
 with db:
  before=db.total_changes
  db.executemany('insert or ignore into seen values(?,?,?,?,?)',changed)
  delta=db.total_changes-before
  summary=dict(instance=instance,pid=os.getpid(),scanned=len(rows),unassigned=unassigned,signals=signals,runs=sum(bool(v['turn']) for v in rows.values()),covered=sum(v['ts']<origin for v in rows.values()),scope=s,mark=mark,version=version,delta=delta,events=sum(map(len,links.values())),missing=gaps)
  db.execute('insert or ignore into journal values(?,?,?,?,?)',(s,mark,instance,stamp,dump(summary)))
  db.execute('insert or replace into checkpoints values(?,?,?,?,?)',(s,mark,stamp,instance,dump(summary)))
def view(s,user):
 b=i.source()
 try:
  if not i.allowed(b,s,user):raise PermissionError()
  rec=db.execute('select stamp,summary,mark from checkpoints where space=?',(s,)).fetchone()
  if not rec or collect(b,s)[2]!=rec[2]:return dict(online=False,scope=s,signals=[],reason='等待更新')
  v=json.loads(rec[1])
  v.update(heartbeat=rec[0],online=now()-rec[0]<12 and str(v['pid'])==os.environ.get('OBSERVER_PID'))
  return v
 finally:b.close()
def watch():
 import ctypes
 api=ctypes.WinDLL("kernel32")
 api.OpenProcess.restype=ctypes.c_void_p
 handle=api.OpenProcess(0x100000,False,int(sys.argv[2]))
 if not handle:return
 origin=now()
 while api.WaitForSingleObject(ctypes.c_void_p(handle),0)==258:
  b=i.source()
  spaces=list(b.execute("select id from workspaces where status='active'"))
  b.close()
  for (s,) in spaces:
   try:scan(s,origin)
   except Exception:continue
  time.sleep(3)
if __name__=='__main__':
 if len(sys.argv)>1:watch()
 else:
  q=json.loads(sys.stdin.buffer.readline())
  if q['op']=='tick':result=i.main(q)
  else:
   result=i.main(q)
   result['observer']=view(q['space'],q['actor'])
  if q['op']!='tick':
   import evidence_trace
   b=i.source()
   if not i.allowed(b,q['space'],q['actor']):raise PermissionError()
   import adoption
   b.row_factory=sqlite3.Row
   current=i.snapshot(b,q['space'],0,now())
   result['adoption']=adoption.inspect(b,q['space'],current)
   fs=list(result['observer'].get('signals',[]))
   for r in result['runs']:
    fs.extend(r['findings'])
    fs.extend(f for f in r.get('candidates',[]) if f not in r['findings'])
   result['traces']=evidence_trace.enrich(b,q['space'],current,fs)
   import improvements
   jobs=improvements.generate([dict(t,space=q['space']) for t in result['traces']])
   result['improvements']=[]
   for t in jobs:
    history=[dict(batch=r['id'],**exp) for r in result['runs'] for exp in r.get('experiments',[]) if exp['id']==t['id']]
    result['improvements'].append(dict(t,evaluation=improvements.evaluate(t),history=history))
   b.close()
  print(dump(result))

