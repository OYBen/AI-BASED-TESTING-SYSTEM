CREATE TABLE workspace_duty_authorities (
    id INTEGER PRIMARY KEY,
    issuer_id TEXT NOT NULL REFERENCES workspace_principals(id),
    grantee_membership_id INTEGER NOT NULL REFERENCES workspace_memberships(id),
    workspace_id TEXT NOT NULL REFERENCES workspaces(id),
    object_kind TEXT NOT NULL,
    object_id INTEGER NOT NULL,
    action TEXT NOT NULL REFERENCES workspace_action_catalog(action),
    scope_version INTEGER NOT NULL,
    business_version INTEGER NOT NULL,
    evidence_attempt_id INTEGER REFERENCES attempts(id),
    evidence_digest TEXT,
    basis_kind TEXT NOT NULL CHECK(basis_kind IN ('current_task_appointment','current_object_approval')),
    basis_reference TEXT NOT NULL,
    delegation_allowed INTEGER NOT NULL CHECK(delegation_allowed IN (0,1)),
    not_after INTEGER NOT NULL,
    revoked_at INTEGER,
    issued_duty_id INTEGER
);
ALTER TABLE workspace_specialist_duties ADD COLUMN authority_id INTEGER REFERENCES workspace_duty_authorities(id);
CREATE TABLE workspace_duty_events (
    id INTEGER PRIMARY KEY,
    duty_id INTEGER NOT NULL REFERENCES workspace_specialist_duties(id),
    authority_id INTEGER NOT NULL REFERENCES workspace_duty_authorities(id),
    actor_id TEXT NOT NULL REFERENCES workspace_principals(id),
    action TEXT NOT NULL,
    reason TEXT NOT NULL,
    occurred_at INTEGER NOT NULL
);
CREATE TABLE workspace_test_cases (
    id INTEGER PRIMARY KEY,
    task_id INTEGER NOT NULL REFERENCES tasks(id),
    workspace_id TEXT NOT NULL REFERENCES workspaces(id),
    scope_version INTEGER NOT NULL,
    title TEXT NOT NULL,
    description TEXT NOT NULL,
    expected TEXT NOT NULL,
    version INTEGER NOT NULL DEFAULT 1,
    updated_by TEXT NOT NULL REFERENCES workspace_principals(id),
    updated_at INTEGER NOT NULL
);

DROP VIEW workspace_member_action_projection;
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
JOIN workspace_duty_authorities authority ON authority.id=d.authority_id AND authority.issued_duty_id=d.id
 AND authority.grantee_membership_id=d.membership_id AND authority.workspace_id=m.workspace_id
 AND authority.object_kind='task' AND authority.object_id=d.task_id
 AND authority.scope_version=d.scope_version AND authority.action=d.action AND authority.revoked_at IS NULL
 AND authority.delegation_allowed=1 AND authority.not_after>unixepoch()
WHERE d.action='task.evidence.read' AND m.base_role IN ('reader','editor')
 AND authority.business_version=(SELECT coalesce(max(id),0) FROM events WHERE task_id=d.task_id)
UNION ALL
SELECT a.id,a.principal_id,NULL,NULL,'platform.access.manage','platform','*',a.appointed_at,1,'system-admin','system-admin',
 (w.password_hash IS NOT NULL),w.active
FROM platform_management_appointments a JOIN workbench_accounts w ON w.principal_id=a.principal_id
JOIN workspace_principals p ON p.id=a.principal_id AND p.active=1 AND p.kind='person' WHERE a.ended_at IS NULL;


CREATE TABLE workspace_task_content_events (
    id INTEGER PRIMARY KEY,
    task_id INTEGER NOT NULL REFERENCES tasks(id),
    scope_version INTEGER NOT NULL,
    actor_id TEXT NOT NULL REFERENCES workspace_principals(id),
    business_version INTEGER NOT NULL,
    action TEXT NOT NULL,
    occurred_at INTEGER NOT NULL
);
