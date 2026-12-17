import hashlib
import json
import pathlib
import shutil
import sqlite3
import sys
from contextlib import closing

def connect_read(path):
    return sqlite3.connect(path.resolve().as_uri()+'?mode=ro',uri=True)

def backup(source,dest):
    if dest.exists():
        raise ValueError('Backup target already exists')
    with closing(connect_read(source)) as c, closing(sqlite3.connect(dest)) as b:
        c.backup(b)
        assert b.execute('PRAGMA quick_check').fetchone()==('ok',)

def file_digest(path):
    with path.open('rb') as data:
        return hashlib.file_digest(data,'sha256').hexdigest()

def inspect(db, evidence, previous):
    manifest={}
    for item in evidence.rglob('*'):
        if item.is_symlink():
            raise ValueError('Evidence may not traverse a symlink')
        if item.is_file():
            manifest[item.relative_to(evidence).as_posix()]=file_digest(item)
    with closing(connect_read(db)) as c:
        tables={name for name, in c.execute("SELECT name FROM sqlite_schema WHERE type='table'")}
        facts={}
        for table in ('tasks','task_scopes','attempts','evidence_uploads','reviews','outbox','outbox_deliveries',
                      'workbench_accounts','workspace_permissions','workspace_mcp_grants','workspace_mcp_grant_actions',
                      'workspace_access_tokens','workspace_dingtalk_conversations','workspace_identities'):
            cols=previous['tables'][table]['columns'] if previous else [name for _,name,*_ in c.execute(f'PRAGMA table_info({table})')]
            assert cols, table
            select=','.join('"'+name+'"' for name in cols)
            rows=sorted(json.dumps(row,ensure_ascii=False,default=lambda value:value.hex()) for row in c.execute(f'SELECT {select} FROM {table}'))
            facts[table]={'count':len(rows),'sha256':hashlib.sha256('\n'.join(rows).encode()).hexdigest(),'columns':cols}
        links=c.execute('SELECT attempt_id,digest FROM evidence_uploads').fetchall()
        missing=sum(manifest.get(f'{attempt}/{digest}.json')!=digest for attempt,digest in links)
        assert missing==0, 'Evidence mismatch'
        result={'schema':c.execute('PRAGMA user_version').fetchone()[0],
                'integrity':c.execute('PRAGMA quick_check').fetchone()[0],
                'foreignKeys':len(c.execute('PRAGMA foreign_key_check').fetchall()),
                'attemptStates':dict(c.execute('SELECT status,count(*) FROM attempts GROUP BY status')),
                'deliveryStates':dict(c.execute('SELECT state,count(*) FROM outbox_deliveries GROUP BY state')),
                'taskStates':dict(c.execute('SELECT status,count(*) FROM tasks GROUP BY status')),
                'evidence':{'files':len(manifest),'linked':len(links),'missing':missing,
                   'sha256':hashlib.sha256(json.dumps(manifest,sort_keys=True).encode()).hexdigest()},
                'tables':facts}
        if 'workspace_role_authority' in tables:
            authority,marker=c.execute('SELECT mode,cutover_at FROM workspace_role_authority').fetchone()
            result.update(authority=authority,cutoverAt=marker)
            result['historicalDelegations']=c.execute("SELECT count(*) FROM workspace_mcp_connections WHERE invalidated_at IS NOT NULL AND connected_at IS NULL AND code_sha256='legacy-unconnected:'||grant_id").fetchone()[0]
        assert result['integrity']=='ok'
        if previous:
            for name in ('tables','attemptStates','deliveryStates','taskStates','evidence','foreignKeys'):
                assert result[name]==previous[name], 'Mismatch: '+name
        return result

op,*args=sys.argv[1:]
args=[pathlib.Path(arg).resolve() for arg in args]
if op=='backup':
    backup(*args)
    print(json.dumps({'sha256':file_digest(args[1])}))
elif op=='clone-evidence':
    assert not args[1].exists()
    shutil.copytree(*args)
elif op=='inspect':
    db,evidence,*prior=args
    print(json.dumps(inspect(db,evidence,json.loads(prior[0].read_text(encoding='utf-8-sig')) if prior else None)))
else:
    raise ValueError('Unknown verification operation')
