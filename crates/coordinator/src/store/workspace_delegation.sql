DROP VIEW IF EXISTS effective_platform_view_grants;
DROP VIEW IF EXISTS effective_workspace_permissions;
DROP VIEW IF EXISTS workspace_role_permissions;
INSERT OR IGNORE INTO workspace_action_catalog VALUES
    ('task.review.decide.confirm','确认审核操作申请','task',0,1,1,0,0),
    ('task.accept.confirm','确认验收操作申请','task',0,1,1,0,0),
    ('task.control.confirm','确认接管操作申请','task',0,1,1,0,0);
CREATE VIEW workspace_role_permissions AS
WITH effective_roles AS (
    SELECT a.id,a.principal_id,a.includes_projects,a.assigned_at,r.id AS role_id,r.name AS role_name,
           r.workspace_id,r.project_id,r.kind AS role_kind,p.kind AS principal_kind
    FROM workspace_role_assignments a JOIN workspace_roles r ON r.id=a.role_id
    JOIN workspace_principals p ON p.id=a.principal_id AND p.active=1
    LEFT JOIN workbench_accounts w ON w.principal_id=p.id
    WHERE r.archived_at IS NULL AND a.revoked_at IS NULL
      AND COALESCE(w.active,1)=1
      AND (a.expires_at IS NULL OR a.expires_at>unixepoch())
)
SELECT r.id,r.principal_id,r.workspace_id,r.project_id,a.action,a.object_kind,a.object_id,
       r.assigned_at AS granted_at,1 AS active,r.role_id,r.role_name
FROM effective_roles r JOIN workspace_role_actions a ON a.role_id=r.role_id
WHERE (a.action<>'project.read' OR r.project_id IS NOT NULL)
  AND (r.principal_kind='person' OR a.action IN ('task.read','task.list','task.evidence.read'))
UNION ALL
SELECT r.id,r.principal_id,r.workspace_id,p.id,a.action,a.object_kind,
       CASE WHEN a.object_kind='project' THEN p.id ELSE a.object_id END,
       r.assigned_at,1,r.role_id,r.role_name
FROM effective_roles r JOIN workspace_role_actions a ON a.role_id=r.role_id
JOIN workspace_action_catalog c ON c.action=a.action AND c.inherited=1
JOIN workspace_projects p ON p.workspace_id=r.workspace_id AND p.status='active'
WHERE r.includes_projects=1 AND r.project_id IS NULL AND r.role_kind='custom'
  AND (r.principal_kind='person' OR a.action IN ('task.read','task.list','task.evidence.read'));

CREATE VIEW effective_workspace_permissions AS
SELECT id,principal_id,workspace_id,project_id,action,object_kind,object_id,granted_at,active
FROM workspace_permissions WHERE (SELECT mode FROM workspace_role_authority WHERE singleton=1)='shadow'
UNION ALL
SELECT id,principal_id,workspace_id,project_id,action,object_kind,object_id,granted_at,active
FROM workspace_role_permissions
WHERE workspace_id IS NOT NULL AND (SELECT mode FROM workspace_role_authority WHERE singleton=1)='roles';

CREATE VIEW effective_platform_view_grants AS
SELECT principal_id,action FROM workbench_platform_view_grants
WHERE (SELECT mode FROM workspace_role_authority WHERE singleton=1)='shadow'
UNION
SELECT principal_id,action FROM workspace_role_permissions
WHERE workspace_id IS NULL AND action IN ('operations.read','integration.read')
  AND (SELECT mode FROM workspace_role_authority WHERE singleton=1)='roles';

CREATE TABLE workspace_mcp_clients (
    id TEXT PRIMARY KEY,
    name TEXT NOT NULL,
    owner_id TEXT NOT NULL REFERENCES workspace_principals(id),
    workspace_id TEXT NOT NULL REFERENCES workspaces(id),
    project_id TEXT,
    token_sha256 TEXT NOT NULL UNIQUE,
    disabled_at INTEGER,
    version INTEGER NOT NULL DEFAULT 1,
    FOREIGN KEY(workspace_id,project_id) REFERENCES workspace_projects(workspace_id,id)
);
CREATE TABLE workspace_mcp_client_actions (
    client_id TEXT NOT NULL REFERENCES workspace_mcp_clients(id),
    action TEXT NOT NULL REFERENCES workspace_action_catalog(action),
    PRIMARY KEY(client_id,action)
);
CREATE TABLE workspace_mcp_evidence_policy (
    workspace_id TEXT NOT NULL,
    project_id TEXT NOT NULL,
    approved_by TEXT NOT NULL REFERENCES workspace_principals(id),
    approved_at INTEGER NOT NULL,
    PRIMARY KEY(workspace_id,project_id),
    FOREIGN KEY(workspace_id,project_id) REFERENCES workspace_projects(workspace_id,id)
);
CREATE TABLE workspace_mcp_connections (
    grant_id TEXT PRIMARY KEY REFERENCES workspace_mcp_grants(id),
    code_sha256 TEXT NOT NULL UNIQUE,
    requested_at INTEGER NOT NULL,
    connected_at INTEGER,
    last_used_at INTEGER,
    invalidated_at INTEGER,
    purpose TEXT NOT NULL
);
CREATE TABLE workspace_mcp_approved_objects (
    grant_id TEXT NOT NULL REFERENCES workspace_mcp_grants(id),
    action TEXT NOT NULL,
    object_kind TEXT NOT NULL,
    object_id TEXT NOT NULL,
    lost_at INTEGER,
    PRIMARY KEY(grant_id,action,object_kind,object_id)
);
CREATE TABLE workspace_mcp_change_requests (
    grant_id TEXT NOT NULL REFERENCES workspace_mcp_grants(id),
    version INTEGER NOT NULL,
    kind TEXT NOT NULL CHECK(kind IN ('extend','renew','restore','extend_resources')),
    request TEXT NOT NULL,
    requested_at INTEGER NOT NULL,
    PRIMARY KEY(grant_id,version)
);
CREATE TABLE workspace_mcp_applications (
    id TEXT PRIMARY KEY,
    client_id TEXT NOT NULL REFERENCES workspace_mcp_clients(id),
    principal_id TEXT NOT NULL REFERENCES workspace_principals(id),
    request TEXT NOT NULL,
    requested_at INTEGER NOT NULL,
    approved_grant_id TEXT REFERENCES workspace_mcp_grants(id)
);
