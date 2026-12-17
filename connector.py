"""Only invoked by a validated in-turn dynamic tool call. No response cache."""
import os,sys,json,subprocess,re,html,time,hashlib
from pathlib import Path
from datetime import datetime,timezone
import sqlite3
root=Path(__file__).parent
policy=root/'scope.json'
raw=policy.read_bytes()
config=json.loads(raw)
doc=config['doc']
story=config['story']
tool,key,manifest,thread,turn,call,work,host,generation,source,revision,commit=sys.argv[1:]
master=tool=='read_dingtalk_document'
def check():
 persistent=config.get('enabled') is True and 'expires' not in config
 legacy='enabled' not in config and type(config.get('expires')) is int and time.time()<config['expires']
 if policy.read_bytes()!=raw or not (persistent or legacy):raise ValueError('native permission inactive or changed')
 actor,space,project=config['principal'],config['workspace'],config['project']
 with sqlite3.connect(Path(config['database']).as_uri()+'?mode=ro',uri=True) as db:
  def need(q,*args):
   if not db.execute(q,args).fetchone():raise ValueError('inactive')
  need("""select 1 from knowledge_sources s join knowledge_verified_commits g on g.source_id=s.id
  where s.workspace_id=? and s.id=? and s.index_revision=? and g.checked_revision=s.index_revision and g.observed_commit=? and s.active=1 and s.usage!='output' and s.project_id is null""",space,source,revision,commit)
  if master:
   need("""select 1 from master_intakes i join master_turns t using(intake_key,generation)
   where i.intake_key||':'||i.generation=? and i.generation=? and i.workspace_id=? and i.principal_id=? and i.state='running' and i.conflicted=0 and t.state='running' and t.deadline>unixepoch() and exists(select 1 from master_conversation_inbound m join conversation_message_versions v on m.message_id=v.message_id where m.intake_key=i.intake_key and v.revision=1 and instr(v.body,?)>0)""",work,generation,space,actor,'https://alidocs.dingtalk.com/i/nodes/'+doc)
  else:
   need("""select 1 from master_planning_work w join master_planning_leases l on w.id=l.work_id
   join master_case_planning_basis b on b.work_id=w.id join master_cases c on c.id=b.case_id join master_intakes i on i.intake_key=c.intake_key
   where w.task_id||':'||w.attribution_version=? and l.runner_id=? and l.generation=? and l.expires_at>unixepoch() and l.accepted_at is not null and c.version=b.case_version
   and i.principal_id=? and i.workspace_id=? and json_extract(w.manifest,'$.project_id')=? and json_extract(w.manifest,'$.role_skill.manifest_id')=? and json_extract(w.manifest,'$.linked_story')=?
   and exists(select 1 from knowledge_inheritance where workspace_id=? and project_id=? and enabled=1)
   and not exists(select 1 from knowledge_exclusions where workspace_id=? and project_id=? and source_id=?)""",work,host,generation,actor,space,project,manifest,story,space,project,space,project,source)
check()
env=os.environ.copy()
home=Path(config['profile'])
env.update(HOME=str(home),USERPROFILE=str(home),LOCALAPPDATA=str(home/'AppData/Local'),APPDATA=str(home/'AppData/Roaming'),TEMP=str(home/'AppData/Local/Temp'),TMP=str(home/'AppData/Local/Temp'))
master=tool=='read_dingtalk_document'
if master and key==doc:
 cmd=[config['dws'],'doc','read','--node',doc,'--profile',config['org'],'--format','json']
elif tool=='read_tapd_story' and key==story:
 env['TAPD_ACCESS_TOKEN']=json.loads((home/'.codex/skills/tapd/config.json').read_text(encoding='utf-8-sig'))['access_token']
 cmd=[config['tapd'],'story','show',story,'--workspace-id',config['tapd_space'],'--no-comments','--json']
else:raise ValueError('out of scope')
start=time.time_ns()
p=subprocess.run(cmd,env=env,capture_output=True,timeout=22,cwd=root)
if p.returncode:raise ValueError('CLI rejected')
data=json.loads(p.stdout)
if master:
 assert data['success'] and data['nodeId']==doc
 title=data['title'];body=data['markdown']
 assert story in body
else:
 assert str(data['id'])==story and str(data['workspace_id'])==config['tapd_space']
 title=data['name'];body=html.unescape(re.sub('<[^>]+>',' ',data['description']))
body=re.sub(r'!\[.*?\]\(.*?\)','[image]',body)
body=re.sub(r'https?://(?!www\.tapd\.cn/)[^\s)]+','[url]',body)
assert 30<len(body)<16000
check()
record=dict(id=key,title=title,body=body,started=str(start),finished=str(time.time_ns()),body_digest=hashlib.sha256(body.encode()).hexdigest(),size=len(body))
data=json.dumps([tool,key,manifest,thread,turn,call,record['body_digest'],record['started'],record['finished']]).encode()
record['proof']=hashlib.sha256(data).hexdigest()
(root/'proofs').mkdir(exist_ok=True)
(root/'proofs'/record['proof']).write_bytes(data)
print(json.dumps(record,ensure_ascii=True))
