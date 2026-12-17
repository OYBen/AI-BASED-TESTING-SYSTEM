from pathlib import Path
import sqlite3,re,json
from adoption import inspect
src=Path(__file__).resolve().parent/'crates/coordinator/src'
b=sqlite3.connect(':memory:')
b.row_factory=sqlite3.Row
b.execute('pragma legacy_alter_table=on')
store=(src/'store.rs').read_text(encoding='utf8')
for name in re.findall(r'include_str!\("([^"]+sql)"',store):
    b.executescript((src/name).read_text(encoding='utf8'))
b.execute(re.search(r'CREATE TABLE agent_role_guides[^;]+',store)[0])
sample={'1':{'mid':1}}
assert not inspect(b,'w',sample)['receipts']
# Populate sparse TEMP projections of the actual schema without issuing business operations.
def add(table,**fields):
    b.execute(f'create temp table if not exists {table} as select * from main.{table} where 0')
    b.execute(f"insert into {table}({','.join(fields)}) values({','.join('?' for _ in fields)})",tuple(fields.values()))
add('agent_role_guides',workspace='w',role='master',version=4,body='secret')
add('dingtalk_integration_receipts',id=1,segment_id=1,workspace_id='w',source_message_id='m')
add('conversation_segments',id=1,workspace_id='w',retention_seconds=600,body_allowed=1)
import time
add('conversation_messages',id=1,segment_id=1,source_message_id='m',direction='inbound',content_state='available',recorded_at=int(time.time()),task_id=7)
add('trusted_channel_intake_authority',receipt_id=1,intake_key='i')
add('master_intakes',workspace_id='w',intake_key='i')
add('knowledge_sources',workspace_id='w',id=1,index_revision=1,active=1,usage='input',source_type='git')
add('knowledge_verified_commits',source_id=1,checked_revision=1,observed_commit='c')
add('agent_observation_events',workspace_id='w',event_type='role_capability',intake_key='i',id=1,generation=1,agent_id='master',created_at=1,input_json='{"source_id":1}',output_json='{"state":"tool_read","commit":"c","manifest":"m","sha256":"d"}')
assert inspect(b,'w',sample)['receipts'][0]['state']=='loaded'
add('native_skill_reads',id=2,role='master',intake_key='i',generation=1,source_id=1,source_revision=1,manifest='m',commit_id='c',finished_ms=1500)
add('task_scopes',task_id=7,workspace_id='w')
for i in (1,2):
    runner='r'+str(i)
    add('attempts',id=i,task_id=7,runner_id=runner,generation=i)
    for j,state in enumerate(['loaded','used']):
        add('knowledge_runner_receipts',id=2*i+j,attempt_id=i,runner_id=runner,workspace_id='w',source_id=1,commit_id='c',state=state,at=2*i+j,payload='{"kind":"skill"}')
r=inspect(b,'w',sample)
assert len(r['first_use'])==3 and len(r['receipts'])==5 and r['rollback'] is None
assert 'secret' not in json.dumps(r) and not inspect(b,'other',sample)['receipts']
b.execute('update knowledge_sources set active=0')
assert not inspect(b,'w',sample)['receipts']
print('OK')

