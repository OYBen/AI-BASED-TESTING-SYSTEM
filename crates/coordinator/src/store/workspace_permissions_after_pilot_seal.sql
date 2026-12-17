-- Only an unsealed pilot can replace ordinary permissions, even if it has expired.
DROP VIEW workspace_role_permissions;
CREATE VIEW workspace_role_permissions AS
SELECT v.* FROM workspace_v2_role_permissions v
WHERE (SELECT mode FROM workspace_membership_authority)='shadow'
    AND NOT EXISTS (
        SELECT 1 FROM master_pilot_sender_restorations r
        WHERE r.principal_id=v.principal_id AND r.sealed_at IS NULL
    )
UNION ALL
SELECT m.* FROM workspace_member_permissions m
WHERE (SELECT mode FROM workspace_membership_authority)='members'
    AND NOT EXISTS (
        SELECT 1 FROM master_pilot_sender_restorations r
        WHERE r.principal_id=m.principal_id AND r.sealed_at IS NULL
    )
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
