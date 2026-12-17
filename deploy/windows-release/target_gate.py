"""Local maintenance protocol. A generation owns a database, never a machine."""
from contextlib import closing
import json,sqlite3,sys,uuid,time
from pathlib import Path

class Busy(RuntimeError):
    pass

def drain(path,key,seconds=150):
    # Commit the admission fence before waiting. Inspector receipts need a writer.
    operate(path,'pause',key,draining=True)
    try:
        end=time.monotonic()+seconds
        while True:
            try:
                return operate(path,'check',key)
            except Busy:
                if time.monotonic()>=end: raise
                time.sleep(.5)
    except BaseException:
        operate(path,'resume',key)
        raise

def operate(path,mode,key,*,draining=False):
    write=mode in ('pause','resume')
    db=sqlite3.connect(Path(path).resolve().as_uri()+('?mode=rw' if write else '?mode=ro'),uri=True,timeout=8)
    with closing(db), db:
        db.execute("BEGIN IMMEDIATE" if write else "BEGIN")
        def one(sql,args=()):return db.execute(sql,args).fetchone()
        exists=one("select 1 from sqlite_schema where name='release_gate'")
        owner=one("select operation from release_gate where id=1") if exists else None
        if mode=='node':
            if not one("select 1 from execution_nodes where id=? and package_sha256=? and state='active'",key.split(':')):raise RuntimeError("unknown node")
            return {'verified':True}
        if mode=='resume':
            if owner!=(key,) or not key:raise RuntimeError("stale release generation")
            db.execute("update release_gate set operation=null where id=1 and operation=?",(key,))
            return {'resumed':True}
        if mode=='pause':
            if str(uuid.UUID(key))!=key:raise ValueError('invalid operation')
            if not exists:
                db.execute('create table release_gate(id integer primary key check(id=1),generation integer not null, operation text)')
                db.execute('insert into release_gate values(1,0,null)')
            if owner and owner[0] and owner!=(key,):raise RuntimeError('another publication owns this instance')
            db.execute('create table if not exists release_operations(operation text primary key)')
            if owner!=(key,):db.execute('insert into release_operations values(?)',(key,))
            for table in ('master_planning_leases','attempts'):
                sql=f"""CREATE TRIGGER release_guard_{table} BEFORE INSERT ON {table}
WHEN EXISTS(SELECT 1 FROM release_gate WHERE operation IS NOT NULL)
BEGIN SELECT RAISE(ABORT,'target draining new leases'); END"""
                old=one('select sql from sqlite_schema where name=?',('release_guard_'+table,))
                if old and old[0]!=sql:raise RuntimeError('unexpected lease guard')
                if not old:db.execute(sql)
            db.execute("update release_gate set generation=generation+1,operation=? where id=1 and operation is null",(key,))
        if mode=='check' and (not key or owner!=(key,)):raise RuntimeError('target not fenced')
        if mode in ('pause','check'):
            if one("select count(*) from sqlite_schema where type='trigger' and name in ('release_guard_master_planning_leases','release_guard_attempts')")[0]!=2:raise RuntimeError('guard missing')
        active=one("select count(*) from attempts where status in ('claimed','loaded','running','stop_pending')")[0]
        leases=one("""select count(*) from master_planning_unreconciled_leases l
          where l.expires_at>unixepoch() or (l.loaded_at is not null and not exists(
          select 1 from master_planning_results r where r.work_id=l.work_id and r.generation=l.generation and r.manifest_digest=l.manifest_digest))""")[0]
        if (active or leases) and not (mode=='pause' and draining):
            raise Busy(f'waiting for safe point: attempts={active}, planners={leases}')
        return {'active':active,'planning':leases,'paused':mode in ('pause','check') or bool(owner and owner[0])}

if __name__=='__main__':
    mode,path,key=sys.argv[1:]
    if mode not in ('drain','pause','resume','check','inspect','node'):raise ValueError('invalid operation')
    print(json.dumps(drain(path,key) if mode=='drain' else operate(path,mode,key)))
