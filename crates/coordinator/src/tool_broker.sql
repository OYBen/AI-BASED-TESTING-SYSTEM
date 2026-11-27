CREATE TABLE fixture_tool_resources (
    id INTEGER PRIMARY KEY,
    project_id TEXT NOT NULL,
    resource_key TEXT NOT NULL,
    UNIQUE(project_id, resource_key)
);

CREATE TABLE fixture_tool_scopes (
    task_id INTEGER PRIMARY KEY REFERENCES tasks(id),
    resource_id INTEGER NOT NULL REFERENCES fixture_tool_resources(id),
    tool_id TEXT NOT NULL CHECK (tool_id = 'fixture-key-value'),
    tool_version TEXT NOT NULL CHECK (tool_version = '1'),
    min_value INTEGER NOT NULL,
    max_value INTEGER NOT NULL,
    CHECK (min_value <= max_value)
);

CREATE TABLE tool_operations (
    task_id INTEGER NOT NULL REFERENCES tasks(id),
    operation_id TEXT NOT NULL,
    attempt_id INTEGER NOT NULL REFERENCES attempts(id),
    generation INTEGER NOT NULL,
    resource_id INTEGER NOT NULL REFERENCES fixture_tool_resources(id),
    parameter_digest TEXT NOT NULL,
    value INTEGER NOT NULL,
    state TEXT NOT NULL CHECK (state IN ('pending_approval', 'dispatching', 'unknown', 'succeeded', 'no_effect', 'denied')),
    effect_reference TEXT,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL,
    PRIMARY KEY (task_id, operation_id)
);

CREATE TABLE tool_approvals (
    id INTEGER PRIMARY KEY,
    task_id INTEGER NOT NULL,
    operation_id TEXT NOT NULL,
    attempt_id INTEGER NOT NULL REFERENCES attempts(id),
    generation INTEGER NOT NULL,
    parameter_digest TEXT NOT NULL,
    actor_id TEXT NOT NULL,
    decision TEXT NOT NULL CHECK (decision IN ('approve', 'deny')),
    expires_at INTEGER NOT NULL,
    consumed_at INTEGER,
    FOREIGN KEY (task_id, operation_id) REFERENCES tool_operations(task_id, operation_id)
);

CREATE TABLE fixture_tool_effects (
    task_id INTEGER NOT NULL,
    operation_id TEXT NOT NULL,
    resource_id INTEGER NOT NULL REFERENCES fixture_tool_resources(id),
    value INTEGER NOT NULL,
    effect_reference TEXT NOT NULL UNIQUE,
    PRIMARY KEY (task_id, operation_id),
    FOREIGN KEY (task_id, operation_id) REFERENCES tool_operations(task_id, operation_id)
);
