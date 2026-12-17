"""B2: read-only attribution over the caller's current authorized snapshot."""
import json
import time

_SQL = """
SELECT d.id receipt,m.id message,d.disposition,p.result authority,p.reason authority_reason,
 p.identity_revision,p.occurred_at,e.decision,e.generation,c.closed choice_closed,
 t.state turn_state,t.input_digest,g.model_id,g.server_version,o.transmission delivery,
 z.id observation,z.config_version,z.context_json
FROM dingtalk_integration_receipts d
JOIN conversation_segments s ON s.id=d.segment_id AND s.workspace_id=d.workspace_id
JOIN conversation_messages m ON m.segment_id=s.id AND m.source_message_id=d.source_message_id
 AND m.direction='inbound' AND m.id=? AND m.content_state='available'
 AND m.recorded_at>?-s.retention_seconds
LEFT JOIN conversation_messages o ON o.segment_id=s.id AND o.reply_to=m.id AND o.id=?
 AND o.content_state='available' AND o.recorded_at>?-s.retention_seconds
LEFT JOIN trusted_channel_request_decisions p ON p.receipt_id=d.id
LEFT JOIN master_dialog_events e ON e.receipt_id=d.id
LEFT JOIN master_dialog_choices c ON c.receipt_id=d.id
LEFT JOIN trusted_channel_intake_authority a ON a.receipt_id=d.id
LEFT JOIN master_intakes i ON i.intake_key=a.intake_key AND i.workspace_id=d.workspace_id
LEFT JOIN master_turns t ON t.intake_key=i.intake_key AND t.generation=i.generation
LEFT JOIN master_model_receipts g ON g.intake_key=t.intake_key AND g.generation=t.generation
LEFT JOIN agent_observation_events z ON z.event_key='semantic:'||d.id AND z.workspace_id=d.workspace_id
 AND z.intake_key=i.intake_key AND z.generation=e.generation
WHERE d.workspace_id=? AND d.id=? AND d.conflicted_at_ms IS NULL AND s.body_allowed=1
 AND (? IS NULL OR o.id IS NOT NULL)
"""

def _facts(b,space,k,row):
    now=int(time.time())
    oid=row['oid']
    record=b.execute(_SQL,(row['mid'],now,oid,now,space,int(k),oid)).fetchone()
    if record is None:return None
    event=dict(record)
    try: context=json.loads(event.pop('context_json') or '{}')
    except ValueError: context={}
    if context.get('trace_contract'):
        event['effect']={k:context.get(k) for k in ('trace_contract','proposal_action','effect_case','effect_task','source_is_prior','question_saved','answer_consumed','open_count')}
    memory=context.get('memory') if isinstance(context,dict) else None
    if isinstance(memory,dict):
        event['coverage']={k:memory[k] for k in ('visible','recent','assigned') if type(memory.get(k))==int}
    event.update(digest=row['digest'],reply_id=oid,material=row.get('reading'),
                 adoption=row.get('adoption'),reference=row.get('ref'),linked=row.get('linked'))
    return event

def _explain(events):
    support=[];counter=[];missing=[];alternatives=[]
    earliest='未定位'
    cause='待查'
    hypothesis='运行记录不足'
    check='核对当轮业务要求、提案原件和处理终态'
    for e in events:
        key=str(e['receipt'])
        def note(label):return key+' · '+label
        if e.get('authority')=='denied':
            support.append(note('当时拒绝 · '+str(e.get('authority_reason'))))
            counter.append(note('明确拒绝不能归作未执行'))
            if earliest=='未定位':
                earliest='H1 入口判权'
                hypothesis='入口已拒绝，需核当时授权变化及拒绝依据'
                cause='假设'
                check='按当时身份修订及操作授权核查，不能用当前权限倒推'
        elif not e.get('authority'):missing.append(note('当时授权决定'))
        if e.get('choice_closed') is not None:
            counter.append(note('选择记录存在，关闭状态不能证明被后轮消费'))
        if e.get('coverage') is not None:
            support.append(note('有上下文计数，不能证明具体条目入选'))
        if e.get('decision'):support.append(note('最终决定 '+e['decision']))
        if e.get('model_id'):counter.append(note('模型进程已结束，不能据此确认模型理解或采用'))
        if e.get('delivery')=='unknown':
            support.append(note('投递结果未知'))
            if earliest=='未定位':
                earliest='H4 投递查证'
                check='查原投递回执与渠道结果，不推定未发'
        if e.get('delivery')=='channel_accepted':counter.append(note('渠道受理不证明已读或业务已完成'))
        if not e.get('delivery'):missing.append(note('投递终态'))
    if len(events)>1:
        missing.extend(['前轮待答与本轮消费的精确关联','逐项上下文选入及失效理由'])
        alternatives.append('多目标歧义或上下文已失效')
    missing.extend(['当轮业务程序版本及适用条款','原始提案与平台排除原因'])
    if earliest=='未定位' and any(e.get('decision') for e in events):
        earliest='H2 最终决定可查，偏差起点待核'
        alternatives.append('模型提案与平台最终决定可能不同')
    return dict(earliest=earliest,cause_status=cause,hypothesis=hypothesis,support=support,
                counter=counter,alternatives=alternatives,missing=missing,next_check=check)

def enrich(b,space,rows,findings):
    result=[]; cache={}
    for f in findings:
        keys=list(dict.fromkeys(str(k) for k in f.get('keys',[])))
        if not keys or any(k not in rows for k in keys):continue
        if len({rows[k]['group'] for k in keys})!=1:continue
        keys.sort(key=lambda k:(rows[k]['ts'],int(k)))
        for k in keys:
            if k not in cache:cache[k]=_facts(b,space,k,rows[k])
        events=[cache[k] for k in keys]
        if None in events:continue
        versions=[{a:e[a] for a in ('receipt','identity_revision','generation','model_id','server_version','config_version')} for e in events]
        diagnosis=_explain(events)
        if any(e.get('decision')=='attach' for e in events[:-1]) and events[-1].get('decision')=='continue' and not events[-1]['reference'] and rows[keys[-1]].get('prior') and not events[-1]['linked']:
            diagnosis.update(earliest='H2/H6 · 追问后编号未续接原件',cause_status='假设',hypothesis='补料提出后，下一轮按待答范围处理。待核原轮是否保存引用及候选是否排除已建单办件。',next_check='核对匹配版本的待答写入与候选 SQL，再用仅改变已建单条件的隔离对照复现。')
            diagnosis['support'].append('编号与同一主体的原件及既有任务对应，未见引用写入。')
            diagnosis['counter'].append('已有任务不等于当时仍有补料权限。')
        result.append(dict(identity=f.get('identity'),keys=keys,kind=f.get('kind'),basis=f.get('basis'),
                           status=f.get('status'),evidence=events,versions=versions,**diagnosis))
    return result

