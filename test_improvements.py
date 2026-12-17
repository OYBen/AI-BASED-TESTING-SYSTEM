import json
from improvements import generate,evaluate

def test_b3():
    trace=dict(identity='model-only',keys=['81'],kind='订单与物流号混淆',
               status='已确认问题',cause_status='证实',basis='private material',
               evidence=[dict(receipt=81,digest='opaque')],versions=[dict(config_version='test')])
    assert not generate([dict(trace,status='疑似'),dict(trace,status='未确认'),dict(trace,evidence=[])])
    task,=generate([trace,trace])
    assert 'private material' not in json.dumps(task)
    assert task==generate([trace])[0]
    assert len(generate([trace,dict(trace,project='other')]))==2
    for cause in ('待查','假设','排除'):
        exp,=generate([dict(trace,cause_status=cause)])
        assert exp['id']==task['id'] and exp['mode']=='investigate'
        assert [c['type'] for c in exp['candidates']]==['experiment']
        assert evaluate(exp)['status']=='待取证'
    assert generate([dict(trace,kind='未分类偏差')])[0]['mode']=='investigate'
    report=evaluate(json.loads(json.dumps(task)))
    good,bad,*unrun=report['results']
    assert good['status']=='隔离通过' and good['tested']==14 and good['rework']==0
    assert bad['id'] in report['rejected'] and bad['rework']>0
    assert bad['clarifications']<good['clarifications']
    assert {f['case'] for f in bad['failures']}=={'异类同号','多件歧义'}
    assert all(r['tested']==0 for r in unrun)
    assert not report['activation'] and not any(c['activation'] for c in task['candidates'])
    task['cases']=[]
    assert evaluate(task)==report
    print([(r['status'],r.get('clarifications'),r.get('rework')) for r in report['results']])

if __name__=='__main__':
    test_b3()

