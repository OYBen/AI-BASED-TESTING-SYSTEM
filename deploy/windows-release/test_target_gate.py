from pathlib import Path
import sqlite3,uuid,tempfile

from target_gate import operate,drain
with tempfile.TemporaryDirectory() as d:
 p=Path(d)/'a.db'
 db=sqlite3.connect(p)
 db.executescript('create table attempts(status);create table master_planning_leases(work_id);create table master_planning_unreconciled_leases(expires_at,loaded_at,work_id,generation,manifest_digest);create table master_planning_results(work_id,generation,manifest_digest);')
 op=str(uuid.uuid4())
 def blocked(cmd):
    try:cmd()
    except (RuntimeError,sqlite3.IntegrityError):return
    assert False
 with db:db.execute("insert into attempts values('running')")
 blocked(lambda:operate(p,'pause',op))
 with db:db.execute("update attempts set status='done'")
 operate(p,'pause',op);operate(p,'pause',op)
 for t in ('attempts','master_planning_leases'):
    blocked(lambda:db.execute(f"insert into {t} values(1)"));db.rollback()
 blocked(lambda:operate(p,'resume',str(uuid.uuid4())))
 operate(p,'check',op);operate(p,'resume',op)
 blocked(lambda:operate(p,'pause',op))
 with db:db.execute("insert into attempts values('running')")
 import concurrent.futures
 with db:db.execute('delete from attempts')
 with concurrent.futures.ThreadPoolExecutor(max_workers=1) as pool:
    for lane in ['attempts','master_planning_leases']:
        op=str(uuid.uuid4())
        db.execute('begin immediate')
        db.execute(f"insert into {lane} values('loaded')")
        if lane!='attempts':db.execute('insert into master_planning_unreconciled_leases values(unixepoch()+60,null,1,1,1)')
        future=pool.submit(operate,p,'pause',op)
        db.commit()
        blocked(future.result)
        with db:
            db.execute(f'delete from {lane}')
            db.execute('delete from master_planning_unreconciled_leases')
        operate(p,'pause',op)
        def claimant():
            from contextlib import closing
            with closing(sqlite3.connect(p)) as client,client:
                client.execute(f"insert into {lane} values('loaded')")
        blocked(pool.submit(claimant).result)
        operate(p,'resume',op)
 print('both contenders: execution and planner protected')
 with db: db.execute("insert into master_planning_unreconciled_leases values(0,1,2,1,'old')")
 blocked(lambda:drain(p,str(uuid.uuid4()),0))
 assert db.execute('select operation from release_gate').fetchone()==(None,)
 def report():
    from contextlib import closing
    import time
    with closing(sqlite3.connect(p)) as c:
        for _ in range(80):
            if c.execute('select operation from release_gate').fetchone()==(op,):break
            time.sleep(.02)
        else: raise AssertionError('pause not visible')
        blocked(lambda:c.execute('insert into master_planning_leases values(2)'))
        c.rollback()
        with c:c.execute('delete from master_planning_unreconciled_leases')
 op=str(uuid.uuid4())
 with concurrent.futures.ThreadPoolExecutor() as pool:
    receipt=pool.submit(report)
    assert drain(p,op,3)['paused']
    receipt.result()
 operate(p,'resume',op)
 db.close()
 print('active / gate / duplicate / stale / ABA / resume OK')

