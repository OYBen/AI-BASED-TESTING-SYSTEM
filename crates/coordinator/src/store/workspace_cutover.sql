DROP TRIGGER mapped_legacy_task_scope;

CREATE TABLE tasks_v32 (
    id INTEGER PRIMARY KEY,
    project_id TEXT,
    source TEXT NOT NULL,
    external_id TEXT NOT NULL,
    objective TEXT NOT NULL,
    created_at INTEGER NOT NULL,
    status TEXT NOT NULL CHECK (status IN (
        'received', 'ready', 'claimed', 'loaded', 'running', 'blocked', 'stop_pending', 'stopped', 'submitted'
    )),
    expectation TEXT,
    manifest TEXT,
    outcome TEXT CHECK (outcome IN ('passed', 'failed', 'inconclusive')),
    blocked_reason TEXT,
    role_id TEXT NOT NULL DEFAULT 'test-worker' CHECK (role_id IN (
        'test-leader', 'test-worker', 'test-auditor', 'test-asset', 'test-repeator'
    )),
    UNIQUE (source, external_id)
);
INSERT INTO tasks_v32
    SELECT id, project_id, source, external_id, objective, created_at, status,
           expectation, manifest, outcome, blocked_reason, role_id FROM tasks;
DROP TABLE tasks;
ALTER TABLE tasks_v32 RENAME TO tasks;
CREATE INDEX ready_tasks ON tasks(id) WHERE status = 'ready';
CREATE INDEX ready_tasks_by_role ON tasks(role_id,id) WHERE status = 'ready';

CREATE TRIGGER mapped_legacy_task_scope AFTER INSERT ON tasks WHEN NEW.project_id IS NOT NULL
BEGIN
    INSERT INTO task_scopes(task_id,workspace_id,delivery_project_id,origin_workspace_id,origin_delivery_project_id)
    SELECT NEW.id, workspace_id, delivery_project_id, workspace_id, delivery_project_id
    FROM workspace_legacy_projects WHERE legacy_project_id=NEW.project_id;
END;

CREATE TABLE workspace_task_baselines (
    task_id INTEGER NOT NULL REFERENCES task_scopes(task_id),
    scope_version INTEGER NOT NULL,
    workspace_id TEXT NOT NULL REFERENCES workspaces(id),
    project_id TEXT,
    policy_version INTEGER,
    target_build TEXT NOT NULL,
    target_environment TEXT NOT NULL,
    expectation TEXT NOT NULL,
    manifest TEXT NOT NULL,
    actor_id TEXT NOT NULL,
    at INTEGER NOT NULL,
    PRIMARY KEY(task_id,scope_version),
    FOREIGN KEY(workspace_id,project_id) REFERENCES workspace_projects(workspace_id,id)
);

CREATE TABLE attempt_delivery_scopes (
    attempt_id INTEGER PRIMARY KEY REFERENCES attempts(id),
    workspace_id TEXT NOT NULL REFERENCES workspaces(id),
    project_id TEXT,
    scope_version INTEGER NOT NULL,
    FOREIGN KEY(workspace_id,project_id) REFERENCES workspace_projects(workspace_id,id)
);
INSERT INTO attempt_delivery_scopes(attempt_id,workspace_id,project_id,scope_version)
    SELECT a.id,s.workspace_id,s.delivery_project_id,s.scope_version FROM attempts a
    JOIN task_scopes s ON s.task_id=a.task_id WHERE s.scope_version=1;
CREATE TRIGGER freeze_attempt_delivery_scope AFTER INSERT ON attempts BEGIN
    INSERT INTO attempt_delivery_scopes(attempt_id,workspace_id,project_id,scope_version)
    SELECT NEW.id,workspace_id,delivery_project_id,scope_version FROM task_scopes WHERE task_id=NEW.task_id;
END;

CREATE TABLE workspace_task_decisions (
    event_id INTEGER PRIMARY KEY REFERENCES events(id),
    task_id INTEGER NOT NULL REFERENCES task_scopes(task_id),
    scope_version INTEGER NOT NULL,
    actor_id TEXT NOT NULL,
    role TEXT NOT NULL,
    action TEXT NOT NULL,
    at INTEGER NOT NULL
);

CREATE TABLE workspace_scope_transfers (
    task_id INTEGER NOT NULL REFERENCES task_scopes(task_id),
    source_version INTEGER NOT NULL,
    workspace_id TEXT NOT NULL,
    target_project_id TEXT NOT NULL,
    target_policy_version INTEGER NOT NULL,
    request_key TEXT NOT NULL,
    requested_by TEXT NOT NULL,
    reason TEXT NOT NULL,
    attempt_id INTEGER REFERENCES attempts(id),
    generation INTEGER,
    requested_at INTEGER NOT NULL,
    completed_by TEXT,
    reconciliation_reference TEXT,
    completed_at INTEGER,
    PRIMARY KEY(task_id,source_version),
    UNIQUE(task_id,request_key),
    FOREIGN KEY(workspace_id,target_project_id) REFERENCES workspace_projects(workspace_id,id)
);

CREATE VIEW task_asset_projects AS
SELECT t.id, COALESCE(t.project_id,m.legacy_project_id) AS project_id FROM tasks t
LEFT JOIN task_scopes s ON s.task_id=t.id
LEFT JOIN workspace_legacy_projects m ON m.workspace_id=s.workspace_id
    AND m.delivery_project_id=s.delivery_project_id;

DROP VIEW tasks_with_withdrawn_assets;
CREATE VIEW tasks_with_withdrawn_assets AS
SELECT t.id FROM tasks t JOIN task_asset_projects p ON p.id=t.id
WHERE EXISTS (SELECT 1 FROM json_each(t.manifest,'$.assets') a JOIN asset_withdrawals w ON w.project_id=p.project_id
    AND w.asset_id=json_extract(a.value,'$.id') AND w.version=json_extract(a.value,'$.version')
    AND w.digest=json_extract(a.value,'$.digest'));

DROP VIEW tasks_with_unavailable_catalog_assets;
CREATE VIEW tasks_with_unavailable_catalog_assets AS
SELECT t.id FROM tasks t JOIN task_asset_projects p ON p.id=t.id
WHERE EXISTS (
    SELECT 1 FROM json_each(t.manifest,'$.assets') a
    WHERE EXISTS (SELECT 1 FROM asset_catalog_revisions r
        WHERE (r.asset_id=json_extract(a.value,'$.id') AND r.version=json_extract(a.value,'$.version'))
        OR r.digest=json_extract(a.value,'$.digest'))
    AND NOT EXISTS (SELECT 1 FROM asset_catalog_assignable u
        WHERE u.project_id=p.project_id AND u.asset_id=json_extract(a.value,'$.id')
        AND u.version=json_extract(a.value,'$.version') AND u.digest=json_extract(a.value,'$.digest'))
);
