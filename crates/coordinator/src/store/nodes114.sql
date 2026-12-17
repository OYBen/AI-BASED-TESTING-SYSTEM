-- No grant for existing tokens. Scope is fixed at new enrollment.
ALTER TABLE execution_nodes ADD COLUMN registration_scope TEXT NOT NULL DEFAULT 'project' CHECK(registration_scope IN ('workspace','project'));
ALTER TABLE execution_nodes ADD COLUMN node_priority INTEGER NOT NULL DEFAULT 0 CHECK(node_priority BETWEEN -1000000 AND 1000000);
ALTER TABLE execution_nodes ADD COLUMN verified_slots INTEGER NOT NULL DEFAULT 1 CHECK(verified_slots BETWEEN 1 AND 32);
ALTER TABLE execution_nodes ADD COLUMN max_slots INTEGER NOT NULL DEFAULT 1 CHECK(max_slots BETWEEN 1 AND verified_slots);
CREATE TABLE node_preferences(
 workspace_id TEXT NOT NULL,project_id TEXT NOT NULL,mode TEXT NOT NULL CHECK(mode IN ('automatic','explicit')),
 default_node_id TEXT REFERENCES execution_nodes(id),role_defaults TEXT NOT NULL CHECK(json_valid(role_defaults)),
 PRIMARY KEY(workspace_id,project_id),
 FOREIGN KEY(workspace_id,project_id) REFERENCES project_execution_node_settings(workspace_id,project_id)
);
INSERT INTO node_preferences SELECT s.workspace_id,s.project_id,'explicit',m.node_id,'{}'
 FROM project_execution_node_settings s LEFT JOIN project_execution_node_members m
 ON s.workspace_id=m.workspace_id AND s.project_id=m.project_id AND m.is_default=1;
CREATE VIEW enrolled_project_scopes AS
 SELECT n.id node_id,n.workspace_id,p.id project_id,m.legacy_project_id
 FROM execution_nodes n JOIN workspaces w ON w.id=n.workspace_id AND w.status='active'
 JOIN workspace_projects p ON p.workspace_id=n.workspace_id AND p.status='active'
 JOIN workspace_legacy_projects m ON m.workspace_id=p.workspace_id AND m.delivery_project_id=p.id
 WHERE n.state<>'revoked' AND (n.registration_scope='workspace' OR
 (n.project_id=p.id AND n.legacy_project_id=m.legacy_project_id));
