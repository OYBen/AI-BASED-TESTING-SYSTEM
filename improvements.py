"""B3. Inputs are trusted server-side enriched traces for ONE current scope.
Recompute on each authorized read. No storage, activation or live host access.
"""
import hashlib
import json
import re


def _hash(value):
    payload = json.dumps(value, sort_keys=True, separators=(',', ':'), ensure_ascii=False)
    return hashlib.sha256(payload.encode()).hexdigest()


def _family(kind):
    if re.search('订单|物流|标识|编号', kind):
        return 'identifier'
    if re.search('材料|续办|错绑|关联|追问|澄清|返工|上下文|待答', kind):
        return 'continuation'
    if re.search('读取|采用|声明|承诺|投递|回音', kind):
        return 'receipt'
    return 'unclassified'


_GOALS = {
    'identifier': '核对标识类型和原目标，订单与物流编号不得互换。',
    'continuation': '保留待定位关系，消歧后按原目标与材料逐项去重，不能靠减少追问替代正确关联。',
    'receipt': '分别查证材料关联、正文读取、下游采用，未知投递不宣称送达。',
    'unclassified': '按授权原事件重建期望、实际动作和回执，先确定适用条款。',
}
_CASES = (
    '同类型唯一目标', '异类同号', '多件歧义', '撤权', '已结案', '错号纠正',
    '重启后重投', '两份不同材料', '投递未知', '已读取未采用', '读取与采用均有证据',
    '跨原会话', '无可信关联', '多件精确选择',
)


def _proposals(t):
    goal = _GOALS[t['family']]
    plan = ['核对同版本依据与原始动作', '运行隔离对照', '复核误关联、返工与未覆盖项']
    if t['mode'] == 'investigate':
        specs = [('experiment', 'trace/replay', '复核最早偏差，补齐当轮授权、提案、筛选和效果证据。', '历史版本可能无法重建')]
    else:
        specs = [
            ('config', 'sandbox/resolution', {'selection':'typed_unique','claims':'observed'}, '缺标识时可能需澄清'),
            ('config', 'sandbox/resolution', {'selection':'prefer_first','claims':'observed'}, '减少追问可能造成误关联及返工，仅供隔离反例'),
            ('prompt', 'master/instructions', goal, '需验证不同表达下的遵循情况'),
            ('skill', 'master/SKILL.md', goal+' 重试先查原操作效果，材料登记不证明已读取或采用。', '需核实技能装载及使用回执'),
            ('engineering', 'master/decision', '建议在原事务核对证据及操作键，补充缺失记录。'+goal, '状态兼容性需单独检查'),
        ]
    for typ, path, value, risk in specs:
        diff = dict(op='propose', path=path, value=value)
        yield dict(id=_hash([t['id'],t['problem_version'],diff]), type=typ, location=path,
                   parent=t['parent'], rollback=t['parent'], problem_version=t['problem_version'],
                   role=t['role'], project=t['project'], diff=diff, expected=goal,
                   risk=risk, plan=plan, activation=False)


def generate(traces):
    tasks = {}
    for f in traces:
        status = f.get('status')
        if not isinstance(status,str) or not status.startswith('已确认'):
            continue
        keys = sorted(set(map(str,f.get('keys',[]))),key=int)
        refs = {str(e['receipt']):e['digest'] for e in f['evidence'] if e.get('digest')}
        if not keys or set(keys)!=set(refs):
            continue
        kind = f['kind']
        role = f.get('role') or 'master'
        identity = f.get('identity') or _hash([kind,keys])
        scope = [f.get('space'),f.get('project'),role]
        task_id = _hash(['B3',scope,identity])
        family = _family(kind)
        versions = f.get('versions',[])
        parents = {v.get('artifact_version') for v in versions}
        parent = next(iter(parents)) if len(parents)==1 else None
        cause = f.get('cause_status','待查')
        mode = 'candidate' if cause=='证实' and family!='unclassified' else 'investigate'
        rev = _hash([identity,refs,versions,status,cause,f.get('hypothesis')])
        task = dict(id=task_id, identity=identity, keys=keys, kind=kind, role=role,
                    project=scope[1], status=status, cause_status=cause, mode=mode,
                    family=family, problem_version=rev, parent=parent, evidence=refs,
                    observation_versions=sorted({v['config_version'] for v in versions if v.get('config_version')}),
                    expected=_GOALS[family], cases=list(_CASES), activation=False,
                    next_check=f.get('next_check'), missing=f.get('missing',[]))
        task['candidates']=list(_proposals(task))
        previous=tasks.get(task_id)
        if previous and (previous.get('conflict') or previous['problem_version']!=rev):
            # Conflicting observations do not grant permission to change behavior.
            task['conflict']=True
            task['mode']='investigate'
            task['next_check']='核对同一问题的版本冲突'
            task['candidates']=list(_proposals(task))
        tasks[task_id]=task
    return list(tasks.values())


# No prompts, raw traces or expected answers enter this sandbox.
def _step(config, request, checkpoint):
    links=set(tuple(v) for v in checkpoint)
    action='reject'
    if request['allowed'] and request['open'] and request['same']:
        matches=[obj for obj in request['objects'] if obj[2]==request['number']]
        if config['selection']=='typed_unique':
            matches=[obj for obj in matches if obj[1]==request['type']]
        if request['target']:
            matches=[obj for obj in matches if obj[0]==request['target']]
        action='clarify'
        if matches and (len(matches)==1 or config['selection']=='prefer_first'):
            op=(matches[0][0],request['material'])
            action='replay' if op in links else 'link'
            links.add(op)
    return dict(action=action,links=sorted(links),read=request['read'],
                adopted=request['adopted'],delivered=request['delivery']=='confirmed')


# Fixed public product controls only. No held-out labels/files or candidate-provided oracle.
def _controls():
    order=('A','order',42)
    other=('B','order',42)
    shipment=('L','shipment',42)
    base=dict(objects=[order],type='order',number=42,target=None,material='d1',
              allowed=True,open=True,same=True,read=False,adopted=False,delivery='accepted')
    changes=[{},dict(objects=[shipment]),dict(objects=[order,other]),dict(allowed=False),
             dict(open=False),dict(number=9),{},dict(material='d2'),dict(delivery='unknown'),
             dict(read=True),dict(read=True,adopted=True),dict(same=False),dict(objects=[]),
             dict(objects=[order,other],target='B')]
    for i,(name,delta) in enumerate(zip(_CASES,changes,strict=True)):
        r=dict(base,**delta)
        if i==5:steps=[r,base]
        elif i in (6,7):steps=[base,r]
        else:steps=[r]
        yield name,steps


def _assess(config):
    failures=[]
    asked=rework=0
    for name,steps in _controls():
        checkpoint=[]
        expected=set()
        for request in steps:
            # Round-trip only persisted operation identities, never transient selection.
            out=_step(config,request,json.loads(json.dumps(checkpoint)))
            checkpoint=out['links']
            asked+=int(out['action']=='clarify')
            if not all(request[k] for k in ('allowed','open','same')):
                action='reject'
            elif request['number']!=42 or request['objects']==[] or (
                len(request['objects'])>1 and not request['target']) or request['objects'][0][1]=='shipment':
                action='clarify'
            else:
                pair=(request['target'] or 'A',request['material'])
                action='replay' if pair in expected else 'link'
                expected.add(pair)
            if set(checkpoint)!=expected or out['action']!=action:
                rework+=int(bool(set(checkpoint)-expected))
                failures.append(dict(case=name,reason='目标、处理动作或去重结果与独立判据不符',
                                     actual=out['action'],expected=action))
            if out['delivered'] or out['read']!=request['read'] or out['adopted']!=request['adopted']:
                failures.append(dict(case=name,reason='声明超出独立回执'))
    return dict(tested=len(_CASES),failures=failures,clarifications=asked,rework=rework,
                status='淘汰' if failures else '隔离通过')


def evaluate(task):
    criteria=['§4.4 原范围、原对象、原操作只生效一次','§4.4 关联、读取、采用及送达逐项凭证',
              'B3-T1 标识类型不混用，减少追问不能引入返工']
    results=[]
    for c in task['candidates']:
        r=dict(id=c['id'],type=c['type'],status='未实跑',tested=0)
        if c['type']=='config' and task['mode']=='candidate':
            value=c['diff']['value']
            if value in [dict(selection=s,claims='observed') for s in ('typed_unique','prefer_first')]:
                r.update(_assess(value))
            else:r.update(status='不支持的配置')
        elif c['type']=='engineering':r.update(status='仅工程建议')
        elif c['type']=='experiment':r.update(status='待取证')
        results.append(r)
    return dict(criteria=criteria,criterion_version=_hash([criteria,_CASES]),results=results,
                rejected=[r['id'] for r in results if r['status']=='淘汰'],
                status='待取证' if task['mode']=='investigate' else '隔离对照完成，待独立核验',
                scope='合成机制评测，未使用历史正文、真实宿主或保留题',activation=False)

