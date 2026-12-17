CREATE TABLE workspace_membership_authority (
    singleton INTEGER PRIMARY KEY CHECK(singleton=1),
    mode TEXT NOT NULL CHECK(mode IN ('shadow','members')),
    revision INTEGER NOT NULL,
    activated_at INTEGER
);
INSERT INTO workspace_membership_authority VALUES(1,'shadow',1,NULL);

CREATE TABLE workspace_memberships (
    id INTEGER PRIMARY KEY,
    workspace_id TEXT NOT NULL REFERENCES workspaces(id),
    principal_id TEXT NOT NULL REFERENCES workspace_principals(id),
    base_role TEXT NOT NULL CHECK(base_role IN ('guest','reader','editor')),
    joined_at INTEGER NOT NULL,
    changed_by TEXT NOT NULL,
    removed_at INTEGER,
    version INTEGER NOT NULL DEFAULT 1
);
CREATE UNIQUE INDEX workspace_current_membership ON workspace_memberships(workspace_id,principal_id) WHERE removed_at IS NULL;
CREATE TABLE workspace_management_appointments (
    id INTEGER PRIMARY KEY,
    membership_id INTEGER NOT NULL REFERENCES workspace_memberships(id),
    appointed_by TEXT NOT NULL,
    appointed_at INTEGER NOT NULL,
    ended_at INTEGER
);
CREATE UNIQUE INDEX workspace_current_management_appointment ON workspace_management_appointments(membership_id) WHERE ended_at IS NULL;
CREATE TABLE platform_management_appointments (
    id INTEGER PRIMARY KEY,
    principal_id TEXT NOT NULL REFERENCES workspace_principals(id),
    appointed_by TEXT NOT NULL,
    appointed_at INTEGER NOT NULL,
    ended_at INTEGER
);
CREATE UNIQUE INDEX platform_current_management_appointment ON platform_management_appointments(principal_id) WHERE ended_at IS NULL;

CREATE TABLE workspace_membership_events (
    id INTEGER PRIMARY KEY,
    actor_id TEXT NOT NULL,
    request_key TEXT NOT NULL,
    input_sha256 TEXT NOT NULL,
    action TEXT NOT NULL,
    workspace_id TEXT,
    at INTEGER NOT NULL,
    reason TEXT NOT NULL,
    before TEXT NOT NULL,
    result TEXT NOT NULL,
    UNIQUE(actor_id,request_key)
);
CREATE TABLE workspace_membership_decisions (
    snapshot_sha256 TEXT NOT NULL,
    difference_sha256 TEXT NOT NULL,
    authorized_by TEXT NOT NULL,
    at INTEGER NOT NULL,
    reason TEXT NOT NULL,
    difference TEXT NOT NULL,
    PRIMARY KEY(snapshot_sha256,difference_sha256)
);
CREATE TABLE workspace_specialist_duties (
    id INTEGER PRIMARY KEY,
    membership_id INTEGER NOT NULL REFERENCES workspace_memberships(id),
    task_id INTEGER NOT NULL REFERENCES tasks(id),
    scope_version INTEGER NOT NULL,
    action TEXT NOT NULL REFERENCES workspace_action_catalog(action),
    basis TEXT NOT NULL,
    appointed_at INTEGER NOT NULL,
    expires_at INTEGER NOT NULL,
    revoked_at INTEGER
);

INSERT INTO workspace_action_catalog VALUES
 ('workspace.report.archived.read','读取本空间已归档报告','task',0,1,1,0,0),
 ('workspace.evidence.summary.read','查看执行证据摘要','task',0,1,1,0,0),
 ('workspace.case.read','查看测试用例','task',0,1,1,0,0),
 ('workspace.case.write','维护测试用例','task',0,1,1,0,0),
 ('workspace.task.edit','编辑测试任务','task',0,1,1,0,0),
 ('workspace.execution.submit','提交职责内执行产出','task',0,1,1,0,0),
 ('workspace.member.manage','管理空间成员','workspace',0,1,0,0,0),
 ('workspace.admin.appoint','任免空间管理员','workspace',0,1,0,0,0),
 ('platform.admin.appoint','任免系统管理员','platform',1,0,0,0,0);

CREATE TABLE workspace_membership_role_actions (
    role TEXT NOT NULL,
    action TEXT NOT NULL REFERENCES workspace_action_catalog(action),
    PRIMARY KEY(role,action)
);
INSERT INTO workspace_membership_role_actions VALUES ('guest','workspace.read');
INSERT INTO workspace_membership_role_actions
SELECT role,action FROM (SELECT 'reader' role UNION ALL SELECT 'editor') CROSS JOIN
 (SELECT 'workspace.read' action UNION ALL SELECT 'project.read' UNION ALL SELECT 'task.list' UNION ALL SELECT 'task.read'
 UNION ALL SELECT 'workspace.report.archived.read' UNION ALL SELECT 'asset_publication.read'
 UNION ALL SELECT 'workspace.evidence.summary.read' UNION ALL SELECT 'workspace.case.read');
INSERT INTO workspace_membership_role_actions VALUES
 ('editor','task.create'),('editor','task.clarify'),('editor','workspace.case.write'),('editor','workspace.task.edit'),
 ('editor','workspace.execution.submit'),('space-admin','workspace.manage'),('space-admin','project.manage'),
 ('space-admin','workspace.member.manage'),('space-admin','workspace.admin.appoint'),('space-admin','membership.read'),
 ('system-admin','platform.access.manage');

CREATE VIEW workspace_v2_role_permissions AS
SELECT * FROM workspace_role_permission_projection WHERE activated=1;

CREATE VIEW workspace_member_action_projection AS
WITH current_members AS (
 SELECT m.*,coalesce(w.active,1) account_active,(w.principal_id IS NULL OR w.password_hash IS NOT NULL) activated
 FROM workspace_memberships m JOIN workspace_principals p ON p.id=m.principal_id AND p.active=1 AND p.kind='person'
 LEFT JOIN workbench_accounts w ON w.principal_id=m.principal_id
 JOIN workspaces s ON s.id=m.workspace_id AND s.status='active'
 WHERE m.removed_at IS NULL AND (w.principal_id IS NOT NULL OR EXISTS(SELECT 1 FROM workspace_identities i
  WHERE i.principal_id=m.principal_id AND i.active=1 AND i.channel='dingtalk'))
), bindings AS (
 SELECT id,principal_id,workspace_id,joined_at,base_role AS role,account_active,activated FROM current_members
 UNION ALL
 SELECT m.id,m.principal_id,m.workspace_id,a.appointed_at,'space-admin',m.account_active,m.activated
 FROM current_members m JOIN workspace_management_appointments a ON a.membership_id=m.id AND a.ended_at IS NULL
), scope_actions AS (
 SELECT b.*,a.action,c.object_kind,c.workspace,c.project
 FROM bindings b JOIN workspace_membership_role_actions a ON a.role=b.role
 JOIN workspace_action_catalog c ON c.action=a.action
)
SELECT id,principal_id,workspace_id,NULL AS project_id,action,
 CASE WHEN object_kind='scope' THEN 'workspace' ELSE object_kind END AS object_kind,
 CASE WHEN object_kind IN ('workspace','scope') THEN workspace_id ELSE '*' END AS object_id,
 joined_at AS granted_at,1 AS active,role AS role_id,role AS role_name,activated,account_active
FROM scope_actions WHERE workspace=1 AND object_kind<>'project'
UNION ALL
SELECT a.id,a.principal_id,a.workspace_id,p.id,a.action,
 CASE WHEN a.object_kind='scope' THEN 'project' ELSE a.object_kind END,
 CASE WHEN a.object_kind IN ('project','scope') THEN p.id ELSE '*' END,
 a.joined_at,1,a.role,a.role,a.activated,a.account_active
FROM scope_actions a JOIN workspace_projects p ON p.workspace_id=a.workspace_id AND p.status='active'
WHERE a.project=1
UNION ALL
SELECT m.id,m.principal_id,m.workspace_id,s.delivery_project_id,d.action,'task',cast(d.task_id AS TEXT),d.appointed_at,1,
 'specialist',d.basis,m.activated,m.account_active
FROM current_members m JOIN workspace_specialist_duties d ON d.membership_id=m.id AND d.revoked_at IS NULL AND d.expires_at>unixepoch()
JOIN task_scopes s ON s.task_id=d.task_id AND s.workspace_id=m.workspace_id AND s.scope_version=d.scope_version
WHERE m.base_role='editor' OR (m.base_role='reader' AND d.action IN ('task.evidence.read','report_snapshot.read'))
UNION ALL
SELECT a.id,a.principal_id,NULL,NULL,'platform.access.manage','platform','*',a.appointed_at,1,'system-admin','system-admin',
 (w.password_hash IS NOT NULL),w.active
FROM platform_management_appointments a JOIN workbench_accounts w ON w.principal_id=a.principal_id
JOIN workspace_principals p ON p.id=a.principal_id AND p.active=1 AND p.kind='person' WHERE a.ended_at IS NULL;

CREATE VIEW workspace_member_permissions AS
SELECT id,principal_id,workspace_id,project_id,action,object_kind,object_id,granted_at,active,role_id,role_name,activated
FROM workspace_member_action_projection WHERE activated=1 AND account_active=1
UNION ALL
SELECT v.* FROM workspace_v2_role_permissions v JOIN workbench_accounts w ON w.principal_id=v.principal_id AND w.superadministrator=1
WHERE v.workspace_id IS NULL AND v.action IN ('platform.access.manage','platform.catalog.read','operations.read','integration.read')
UNION ALL
SELECT v.* FROM workspace_v2_role_permissions v JOIN workspace_principals p ON p.id=v.principal_id AND p.kind='service';

DROP VIEW workspace_role_permissions;
CREATE VIEW workspace_role_permissions AS
SELECT v.* FROM workspace_v2_role_permissions v WHERE (SELECT mode FROM workspace_membership_authority)='shadow'
UNION ALL
SELECT m.* FROM workspace_member_permissions m WHERE (SELECT mode FROM workspace_membership_authority)='members';
CREATE TABLE workspace_member_mcp_grants (
    grant_id TEXT PRIMARY KEY REFERENCES workspace_mcp_grants(id),
    membership_id INTEGER NOT NULL REFERENCES workspace_memberships(id)
);
