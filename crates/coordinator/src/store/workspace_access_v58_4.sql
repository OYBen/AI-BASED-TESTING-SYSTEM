DROP VIEW workspace_role_permissions;
CREATE VIEW workspace_role_permission_projection AS
WITH effective_roles AS (
    SELECT a.id,a.principal_id,a.includes_projects,a.assigned_at,r.id AS role_id,r.name AS role_name,
           r.workspace_id,r.project_id,r.kind AS role_kind,p.kind AS principal_kind,
           (w.username IS NULL OR w.password_hash IS NOT NULL) AS activated
    FROM workspace_role_assignments a JOIN workspace_roles r ON r.id=a.role_id
    JOIN workspace_principals p ON p.id=a.principal_id AND p.active=1
    LEFT JOIN workbench_accounts w ON w.principal_id=p.id
    WHERE r.archived_at IS NULL AND a.revoked_at IS NULL
      AND COALESCE(w.active,1)=1
      AND (a.expires_at IS NULL OR a.expires_at>unixepoch())
)
SELECT r.id,r.principal_id,r.workspace_id,r.project_id,a.action,a.object_kind,a.object_id,
       r.assigned_at AS granted_at,1 AS active,r.role_id,r.role_name,r.activated
FROM effective_roles r JOIN workspace_role_actions a ON a.role_id=r.role_id
WHERE (a.action<>'project.read' OR r.project_id IS NOT NULL)
  AND (r.principal_kind='person' OR a.action IN ('task.read','task.list','task.evidence.read'))
UNION ALL
SELECT r.id,r.principal_id,r.workspace_id,p.id,a.action,a.object_kind,
       CASE WHEN a.object_kind='project' THEN p.id ELSE a.object_id END,
       r.assigned_at,1,r.role_id,r.role_name,r.activated
FROM effective_roles r JOIN workspace_role_actions a ON a.role_id=r.role_id
JOIN workspace_action_catalog c ON c.action=a.action AND c.inherited=1
JOIN workspace_projects p ON p.workspace_id=r.workspace_id AND p.status='active'
WHERE r.includes_projects=1 AND r.project_id IS NULL AND r.role_kind='custom'
  AND (r.principal_kind='person' OR a.action IN ('task.read','task.list','task.evidence.read'));

CREATE VIEW workspace_role_permissions AS
SELECT * FROM workspace_role_permission_projection WHERE activated=1;

INSERT INTO workspace_roles(id,name,description,workspace_id,project_id,kind)
SELECT 'builtin:project-viewer:'||hex(workspace_id)||':'||hex(id),'项目默认查看',
       '查看本项目概况、测试任务和项目内原始证据',workspace_id,id,'builtin'
FROM workspace_projects;
INSERT INTO workspace_role_actions(role_id,action,object_kind,object_id)
SELECT r.id,a.action,a.object_kind,CASE WHEN a.object_kind='project' THEN r.project_id ELSE '*' END
FROM workspace_roles r CROSS JOIN (
 SELECT 'project.read' AS action,'project' AS object_kind
 UNION ALL SELECT 'task.read','task' UNION ALL SELECT 'task.evidence.read','task'
) a WHERE r.id LIKE 'builtin:project-viewer:%';

CREATE TRIGGER workspace_project_default_role AFTER INSERT ON workspace_projects
BEGIN
    INSERT INTO workspace_roles(id,name,description,workspace_id,project_id,kind)
    VALUES('builtin:project-viewer:'||hex(NEW.workspace_id)||':'||hex(NEW.id),'项目默认查看',
           '查看本项目概况、测试任务和项目内原始证据',NEW.workspace_id,NEW.id,'builtin');
    INSERT INTO workspace_role_actions VALUES
      ('builtin:project-viewer:'||hex(NEW.workspace_id)||':'||hex(NEW.id),'project.read','project',NEW.id),
      ('builtin:project-viewer:'||hex(NEW.workspace_id)||':'||hex(NEW.id),'task.read','task','*'),
      ('builtin:project-viewer:'||hex(NEW.workspace_id)||':'||hex(NEW.id),'task.evidence.read','task','*');
END;

ALTER TABLE workspace_mcp_approved_objects ADD COLUMN loss_reason TEXT;
CREATE TABLE workspace_mcp_loss_history (
    id INTEGER PRIMARY KEY,
    grant_id TEXT NOT NULL REFERENCES workspace_mcp_grants(id),
    action TEXT NOT NULL,
    object_kind TEXT NOT NULL,
    object_id TEXT NOT NULL,
    lost_at INTEGER NOT NULL,
    cause TEXT NOT NULL
);
CREATE INDEX workspace_mcp_loss_history_grant ON workspace_mcp_loss_history(grant_id,lost_at);
INSERT INTO workspace_mcp_loss_history(grant_id,action,object_kind,object_id,lost_at,cause)
SELECT grant_id,action,object_kind,object_id,lost_at,'legacy_unclassified'
FROM workspace_mcp_approved_objects WHERE lost_at IS NOT NULL;
CREATE TRIGGER workspace_mcp_record_loss AFTER UPDATE OF lost_at ON workspace_mcp_approved_objects
WHEN OLD.lost_at IS NULL AND NEW.lost_at IS NOT NULL
BEGIN
    INSERT INTO workspace_mcp_loss_history(grant_id,action,object_kind,object_id,lost_at,cause)
    VALUES(NEW.grant_id,NEW.action,NEW.object_kind,NEW.object_id,NEW.lost_at,coalesce(NEW.loss_reason,'legacy_unclassified'));
END;
