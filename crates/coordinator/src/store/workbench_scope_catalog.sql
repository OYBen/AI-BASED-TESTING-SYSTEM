ALTER TABLE workspaces ADD COLUMN display_name TEXT;
ALTER TABLE workspaces ADD COLUMN owner_id TEXT REFERENCES workspace_principals(id);
ALTER TABLE workspace_projects ADD COLUMN display_name TEXT;
ALTER TABLE workspace_projects ADD COLUMN owner_id TEXT REFERENCES workspace_principals(id);
CREATE TABLE workbench_platform_view_grants (
    principal_id TEXT NOT NULL REFERENCES workspace_principals(id),
    action TEXT NOT NULL CHECK(action IN ('operations.read','integration.read')),
    PRIMARY KEY(principal_id,action)
);
CREATE TABLE workbench_scope_changes (
    id INTEGER PRIMARY KEY,
    actor_id TEXT NOT NULL,
    operation TEXT NOT NULL,
    workspace_id TEXT,
    project_id TEXT,
    details TEXT NOT NULL,
    at INTEGER NOT NULL
);
