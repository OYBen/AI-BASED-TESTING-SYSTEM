CREATE TABLE inspector_app_server_bindings (
    attempt_id INTEGER PRIMARY KEY REFERENCES attempts(id),
    inspector_id TEXT NOT NULL REFERENCES inspector_nodes(inspector_id),
    workspace_id TEXT NOT NULL,
    bound_at INTEGER NOT NULL
);
