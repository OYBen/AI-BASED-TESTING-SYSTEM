CREATE TABLE task_control_decisions (
    task_id INTEGER NOT NULL REFERENCES tasks(id),
    version INTEGER NOT NULL CHECK (version >= 1),
    request_key TEXT NOT NULL,
    attempt_id INTEGER NOT NULL REFERENCES attempts(id),
    generation INTEGER NOT NULL CHECK (generation >= 1),
    desired TEXT NOT NULL CHECK (desired IN ('paused', 'manual', 'automation')),
    actor_id TEXT NOT NULL,
    request TEXT NOT NULL,
    at INTEGER NOT NULL,
    PRIMARY KEY (task_id, version),
    UNIQUE (task_id, request_key)
);
