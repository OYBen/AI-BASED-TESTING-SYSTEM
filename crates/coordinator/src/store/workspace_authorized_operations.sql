INSERT INTO workspace_action_catalog VALUES
 ('workspace.control.pause','暂停当前执行','task',0,1,1,0,0),
 ('workspace.control.take_over','接管当前执行','task',0,1,1,0,0),
 ('workspace.control.hand_back','交还当前执行','task',0,1,1,0,0),
 ('workspace.delivery.send','首次外发已冻结报告','task',0,1,1,0,0),
 ('workspace.delivery.retry','补发原投递','task',0,1,1,0,0),
 ('workspace.asset.share.publish','批准对指定空间共享资产版本','task',0,1,1,0,0),
 ('workspace.asset.share.adopt','采用指定跨空间资产版本','project',0,0,1,0,0);
CREATE TABLE workspace_project_duty_appointments (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    action TEXT NOT NULL REFERENCES workspace_action_catalog(action),
    workspace_id TEXT NOT NULL,
    project_id TEXT NOT NULL,
    object_kind TEXT NOT NULL,
    object_id INTEGER NOT NULL,
    binding_digest TEXT NOT NULL,
    selector TEXT NOT NULL,
    source_digest TEXT NOT NULL,
    issuer_id TEXT NOT NULL REFERENCES workspace_principals(id),
    approver_id TEXT NOT NULL REFERENCES workspace_principals(id),
    grantee_id TEXT NOT NULL REFERENCES workspace_principals(id),
    membership_id INTEGER NOT NULL REFERENCES workspace_memberships(id),
    membership_version INTEGER NOT NULL,
    registered_by TEXT NOT NULL REFERENCES workspace_principals(id),
    registered_at INTEGER NOT NULL,
    request_key TEXT NOT NULL,
    expires_at INTEGER,
    approved_at INTEGER,
    issued_at INTEGER,
    consumed_at INTEGER,
    revoked_at INTEGER,
    CHECK (issuer_id<>approver_id AND issuer_id<>grantee_id AND approver_id<>grantee_id),
    FOREIGN KEY (workspace_id,project_id) REFERENCES workspace_projects(workspace_id,id),
    UNIQUE (registered_by,request_key)
);
CREATE INDEX workspace_project_duty_effective
  ON workspace_project_duty_appointments(workspace_id,project_id,action,object_kind,object_id,grantee_id);
CREATE TABLE workspace_project_duty_events (
    appointment_id INTEGER NOT NULL REFERENCES workspace_project_duty_appointments(id),
    operation TEXT NOT NULL CHECK(operation IN ('register','approve','issue','consume','revoke')),
    actor_id TEXT NOT NULL REFERENCES workspace_principals(id),
    at INTEGER NOT NULL,
    reason TEXT NOT NULL,
    PRIMARY KEY(appointment_id,operation)
);
CREATE VIEW workspace_live_project_duties AS
SELECT a.* FROM workspace_project_duty_appointments a
JOIN workspace_memberships m ON m.id=a.membership_id AND m.principal_id=a.grantee_id
 AND m.workspace_id=a.workspace_id AND m.base_role='editor' AND m.version=a.membership_version AND m.removed_at IS NULL
JOIN workspace_principals p ON p.id=a.grantee_id AND p.active=1 AND p.kind='person'
JOIN workbench_accounts w ON w.principal_id=p.id AND w.active=1 AND w.password_hash IS NOT NULL AND w.temporary_until IS NULL
JOIN workspace_principals i ON i.id=a.issuer_id AND i.active=1 AND i.kind='person'
JOIN workbench_accounts iw ON iw.principal_id=i.id AND iw.active=1 AND iw.password_hash IS NOT NULL AND iw.temporary_until IS NULL
WHERE a.approved_at IS NOT NULL AND a.issued_at IS NOT NULL AND a.revoked_at IS NULL AND a.consumed_at IS NULL
 AND a.expires_at>unixepoch();
