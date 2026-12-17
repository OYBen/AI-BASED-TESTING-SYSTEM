CREATE TABLE workspaces (
    id TEXT NOT NULL PRIMARY KEY,
    organization_id TEXT NOT NULL,
    status TEXT NOT NULL DEFAULT 'active' CHECK (status IN ('active', 'inactive')),
    created_at INTEGER NOT NULL DEFAULT 0
);

CREATE TABLE workspace_projects (
    workspace_id TEXT NOT NULL REFERENCES workspaces(id),
    id TEXT NOT NULL,
    status TEXT NOT NULL DEFAULT 'active' CHECK (status IN ('active', 'inactive')),
    delivery_type TEXT NOT NULL DEFAULT 'other'
        CHECK (delivery_type IN ('iteration', 'release', 'maintenance', 'other')),
    policy_version INTEGER NOT NULL DEFAULT 1 CHECK (policy_version > 0),
    PRIMARY KEY (workspace_id, id)
);

CREATE TABLE workspace_legacy_projects (
    legacy_project_id TEXT NOT NULL PRIMARY KEY,
    workspace_id TEXT NOT NULL,
    delivery_project_id TEXT NOT NULL,
    confirmed_at INTEGER NOT NULL DEFAULT 0,
    UNIQUE (workspace_id, delivery_project_id),
    FOREIGN KEY (workspace_id, delivery_project_id) REFERENCES workspace_projects(workspace_id, id)
);

CREATE TABLE task_scopes (
    task_id INTEGER PRIMARY KEY REFERENCES tasks(id),
    workspace_id TEXT NOT NULL REFERENCES workspaces(id),
    delivery_project_id TEXT,
    scope_version INTEGER NOT NULL DEFAULT 1 CHECK (scope_version > 0),
    origin_workspace_id TEXT NOT NULL REFERENCES workspaces(id),
    origin_delivery_project_id TEXT,
    FOREIGN KEY (workspace_id, delivery_project_id) REFERENCES workspace_projects(workspace_id, id),
    FOREIGN KEY (origin_workspace_id, origin_delivery_project_id) REFERENCES workspace_projects(workspace_id, id)
);

CREATE INDEX task_scopes_by_project ON task_scopes(workspace_id, delivery_project_id, task_id);

CREATE TABLE workspace_intake_actors (
    task_id INTEGER PRIMARY KEY REFERENCES task_scopes(task_id),
    principal_id TEXT NOT NULL,
    source_instance TEXT NOT NULL,
    received_at INTEGER NOT NULL
);

CREATE TABLE task_scope_history (
    task_id INTEGER NOT NULL REFERENCES task_scopes(task_id),
    scope_version INTEGER NOT NULL CHECK (scope_version > 1),
    from_workspace_id TEXT NOT NULL REFERENCES workspaces(id),
    from_delivery_project_id TEXT,
    to_workspace_id TEXT NOT NULL REFERENCES workspaces(id),
    to_delivery_project_id TEXT,
    actor_id TEXT NOT NULL,
    reason TEXT NOT NULL,
    at INTEGER NOT NULL,
    PRIMARY KEY (task_id, scope_version),
    FOREIGN KEY (from_workspace_id, from_delivery_project_id) REFERENCES workspace_projects(workspace_id, id),
    FOREIGN KEY (to_workspace_id, to_delivery_project_id) REFERENCES workspace_projects(workspace_id, id)
);

CREATE TRIGGER task_scopes_keep_origin
BEFORE UPDATE OF origin_workspace_id, origin_delivery_project_id ON task_scopes
WHEN OLD.origin_workspace_id IS NOT NEW.origin_workspace_id
    OR OLD.origin_delivery_project_id IS NOT NEW.origin_delivery_project_id
BEGIN
    SELECT RAISE(ABORT, 'task original scope is immutable');
END;

CREATE TRIGGER mapped_legacy_task_scope
AFTER INSERT ON tasks
BEGIN
    INSERT INTO task_scopes (
        task_id, workspace_id, delivery_project_id, origin_workspace_id, origin_delivery_project_id
    )
    SELECT NEW.id, workspace_id, delivery_project_id, workspace_id, delivery_project_id
    FROM workspace_legacy_projects
    WHERE legacy_project_id = NEW.project_id;
END;
