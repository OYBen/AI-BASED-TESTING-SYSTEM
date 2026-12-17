"""B4 read projection, scoped to an authorized insight.snapshot in the same transaction."""
import json
import time

_SCOPE = """
WITH visible AS (
 SELECT d.id receipt,a.intake_key,m.task_id
 FROM json_each(?) j
 JOIN dingtalk_integration_receipts d ON d.id=cast(j.key AS INTEGER)
 JOIN conversation_segments s ON s.id=d.segment_id AND s.workspace_id=d.workspace_id
 JOIN conversation_messages m ON m.id=j.value AND m.direction='inbound'
 AND m.segment_id=s.id AND m.source_message_id=d.source_message_id
 LEFT JOIN trusted_channel_intake_authority a ON a.receipt_id=d.id
 WHERE d.workspace_id=? AND d.conflicted_at_ms IS NULL AND s.body_allowed=1
 AND m.content_state='available' AND m.recorded_at>?-s.retention_seconds
)
"""
# Equivalent to role_skills::allowed, rechecked on every read.
_ALLOWED = """
 JOIN knowledge_sources k ON k.workspace_id=? AND k.id=x.source_id
 JOIN knowledge_verified_commits g ON g.source_id=k.id AND g.checked_revision=k.index_revision
 AND g.observed_commit=x.commit_id
 WHERE k.active=1 AND k.usage<>'output' AND k.source_type='git'
 AND (k.project_id=x.project OR (k.project_id IS NULL AND (x.project IS NULL OR EXISTS(
 SELECT 1 FROM knowledge_inheritance h WHERE h.workspace_id=k.workspace_id AND h.project_id=x.project AND h.enabled=1))))
 AND NOT EXISTS(SELECT 1 FROM knowledge_exclusions e WHERE e.workspace_id=k.workspace_id
 AND e.project_id=x.project AND e.source_id=k.id)
"""
_ROLE = _SCOPE + """
,x AS (
 SELECT v.receipt,z.id event_id,z.agent_id role,z.project_id project,z.generation,z.work_id,
 z.created_at at,z.output_json data,json_extract(z.input_json,'$.source_id') source_id,
 json_extract(z.output_json,'$.commit') commit_id,z.intake_key
 FROM visible v JOIN agent_observation_events z ON z.intake_key=v.intake_key
 JOIN master_intakes i ON i.intake_key=v.intake_key AND i.workspace_id=z.workspace_id
 WHERE z.workspace_id=? AND z.event_type='role_capability' AND z.agent_id IN ('master','test-leader')
 AND json_valid(z.input_json) AND json_valid(z.output_json)
)
SELECT x.*,l.runner_id,n.id native_id,n.finished_ms
FROM x
LEFT JOIN master_planning_leases l ON l.work_id=x.work_id AND l.generation=x.generation
LEFT JOIN native_skill_reads n ON n.role=x.role AND n.generation=x.generation
 AND n.manifest=json_extract(x.data,'$.manifest') AND n.source_id=x.source_id
 AND n.commit_id=x.commit_id AND EXISTS(SELECT 1 FROM knowledge_sources k
 WHERE k.id=n.source_id AND k.index_revision=n.source_revision)
 AND ((x.role='master' AND n.intake_key=x.intake_key) OR
 (x.role='test-leader' AND x.work_id=n.work_id AND EXISTS(
 SELECT 1 FROM master_planning_work w WHERE w.id=n.work_id AND w.intake_key=x.intake_key)))
""" + _ALLOWED

_WORKER = _SCOPE + """
,x AS (
 SELECT min(v.receipt) receipt,r.id event_id,r.runner_id,r.attempt_id,a.task_id,a.generation,
 r.project_id project,r.source_id,r.commit_id,r.relative_path,r.digest,r.state,r.at
 FROM visible v JOIN attempts a ON a.task_id=v.task_id
 JOIN knowledge_runner_receipts r ON r.attempt_id=a.id AND r.runner_id=a.runner_id
 JOIN task_scopes t ON t.task_id=a.task_id AND t.workspace_id=r.workspace_id
 AND t.delivery_project_id IS r.project_id
 WHERE r.workspace_id=? AND json_extract(r.payload,'$.kind')='skill'
 GROUP BY r.id
)
SELECT x.* FROM x
""" + _ALLOWED

_NATIVE = _SCOPE + """
,x AS (
 SELECT DISTINCT v.receipt,n.id event_id,n.id native_id,n.role,n.generation,n.work_id,
 l.runner_id,n.source_id,n.source_revision,n.commit_id,n.manifest,n.finished_ms,
 t.delivery_project_id project,n.result_digest digest
 FROM visible v JOIN master_cases c ON c.intake_key=v.intake_key
 JOIN native_skill_reads n ON n.case_id=c.id
 JOIN master_case_main_tasks a ON a.case_id=c.id
 JOIN task_scopes t ON t.task_id=a.task_id AND t.workspace_id=?
 LEFT JOIN master_planning_work w ON w.id=n.work_id AND w.intake_key=c.intake_key AND w.task_id=a.task_id
 LEFT JOIN master_planning_leases l ON l.work_id=w.id AND l.generation=n.generation
 WHERE (n.role='master' AND n.intake_key=v.intake_key) OR
 (n.role='test-leader' AND l.work_id IS NOT NULL AND t.scope_version=w.scope_version)
)
SELECT x.* FROM x
""" + _ALLOWED + " AND k.index_revision=x.source_revision"

def inspect(b,space,rows):
    """Caller provides only currently authorized rows. Never infer rollback from version order."""
    missing=['未见明确的回退操作及生效凭据','角色指引配置版本不证明当轮使用']
    receipts=[]
    guides=[]
    params=(json.dumps({k:v['mid'] for k,v in rows.items()}),space,int(time.time()),space,space)
    if rows:
        guides=[dict(r) for r in b.execute("""SELECT role,version,created FROM agent_role_guides a
          WHERE workspace=? AND role IN ('master','test-leader') AND version=(
          SELECT max(version) FROM agent_role_guides WHERE workspace=a.workspace AND role=a.role)
          ORDER BY role""",(space,))]
        for r in b.execute(_ROLE,params):
            item=dict(r)
            item.pop('intake_key')
            data=json.loads(item.pop('data'))
            if not isinstance(data,dict):continue
            item.update({k:data.get(k) for k in ('host','template','version','manifest','entry','sha256','policy')})
            loaded=data.get('state') in ('tool_read','instructions_supplied') and bool(item['manifest'] and item['sha256'])
            item['state']='used' if loaded and item['native_id'] is not None else 'loaded' if loaded else 'unavailable'
            item['source']='role_capability'
            receipts.append(item)
        seen={v.get('native_id') for v in receipts if v.get('state')=='used'}
        for r in b.execute(_NATIVE,params):
            if r['native_id'] not in seen:
                receipts.append(dict(r,source='native_skill_reads',state='used'))
                seen.add(r['native_id'])
        for r in b.execute(_WORKER,params):
            receipts.append(dict(r,role='worker',source='knowledge_runner_receipts'))
    receipts.sort(key=lambda x:(x.get('finished_ms') or x['at']*1000,x['event_id']))
    first={}
    for item in receipts:
        if item['state']=='used':
            key=tuple(item.get(k) for k in ('role','project','runner_id','source_id','commit_id','template',
                                          'version','entry','sha256','policy','relative_path','digest'))
            first.setdefault(key,item)
    for role in ('master','test-leader','worker'):
        if not any(r['role']==role for r in first.values()):
            missing.append(role+' 在可见范围内缺使用回执')
    return dict(guides=guides,receipts=receipts,first_use=list(first.values()),
                first_use_scope='当前授权样本按回执时间，非全局首用',rollback=None,missing=missing)

