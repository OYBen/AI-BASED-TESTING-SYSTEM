CREATE TABLE master_pilot_sender_restorations (
    principal_id TEXT PRIMARY KEY REFERENCES workspace_principals(id),
    username TEXT NOT NULL UNIQUE REFERENCES workbench_accounts(username),
    app_id TEXT NOT NULL,
    corp_id TEXT NOT NULL,
    conversation_id TEXT NOT NULL,
    sender_staff_id TEXT NOT NULL,
    workspace_id TEXT NOT NULL,
    project_id TEXT NOT NULL,
    activated_at INTEGER NOT NULL,
    expires_at INTEGER NOT NULL CHECK(expires_at>activated_at),
    sealed_at INTEGER,
    FOREIGN KEY (workspace_id,project_id) REFERENCES workspace_projects(workspace_id,id)
);

CREATE VIEW master_pilot_sender_active AS
SELECT r.* FROM master_pilot_sender_restorations r
JOIN workbench_accounts a ON a.username=r.username AND a.principal_id=r.principal_id AND a.active=1
    AND a.superadministrator=0 AND a.administrator=0
JOIN workspace_principals p ON p.id=r.principal_id AND p.active=1 AND p.kind='person'
JOIN workspace_identities i ON i.principal_id=r.principal_id AND i.channel='dingtalk' AND i.issuer=r.app_id
    AND i.tenant=r.corp_id AND i.subject=r.sender_staff_id AND i.active=1
JOIN workspace_dingtalk_conversations c ON c.app_id=r.app_id AND c.corp_id=r.corp_id
    AND c.conversation_id=r.conversation_id AND c.workspace_id=r.workspace_id AND c.project_id=r.project_id
JOIN workspace_projects j ON j.workspace_id=r.workspace_id AND j.id=r.project_id AND j.status='active'
JOIN workspaces w ON w.id=r.workspace_id AND w.status='active'
WHERE r.sealed_at IS NULL AND r.expires_at>unixepoch();

DROP VIEW workspace_role_permissions;
CREATE VIEW workspace_role_permissions AS
SELECT v.* FROM workspace_v2_role_permissions v
WHERE (SELECT mode FROM workspace_membership_authority)='shadow'
    AND NOT EXISTS(SELECT 1 FROM master_pilot_sender_restorations r WHERE r.principal_id=v.principal_id)
UNION ALL
SELECT m.* FROM workspace_member_permissions m
WHERE (SELECT mode FROM workspace_membership_authority)='members'
    AND NOT EXISTS(SELECT 1 FROM master_pilot_sender_restorations r WHERE r.principal_id=m.principal_id)
UNION ALL
SELECT 0,r.principal_id,r.workspace_id,r.project_id,a.action,a.object_kind,
   CASE WHEN a.object_kind='project' THEN r.project_id ELSE '*' END,
   r.activated_at,1,'master-pilot-sender','master-pilot-sender',1
FROM master_pilot_sender_active r
CROSS JOIN (
    SELECT 'project.read' action,'project' object_kind
    UNION ALL SELECT 'task.list','project'
    UNION ALL SELECT 'task.create','project'
    UNION ALL SELECT 'task.read','task'
    UNION ALL SELECT 'task.clarify','task'
) a
WHERE (SELECT mode FROM workspace_membership_authority)='members';
