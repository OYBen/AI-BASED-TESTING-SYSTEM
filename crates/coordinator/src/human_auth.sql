CREATE TABLE human_projects (
    project_id TEXT PRIMARY KEY,
    enforced_at INTEGER NOT NULL
);

CREATE TABLE human_credentials (
    id INTEGER PRIMARY KEY,
    project_id TEXT NOT NULL REFERENCES human_projects(project_id),
    actor_id TEXT NOT NULL,
    role TEXT NOT NULL CHECK (role IN ('leader', 'reviewer', 'acceptor')),
    token_sha256 TEXT NOT NULL UNIQUE,
    issued_at INTEGER NOT NULL,
    revoked_at INTEGER
);

CREATE TABLE human_action_audit (
    event_id INTEGER PRIMARY KEY REFERENCES events(id),
    task_id INTEGER NOT NULL REFERENCES tasks(id),
    project_id TEXT NOT NULL,
    actor_id TEXT NOT NULL,
    role TEXT NOT NULL CHECK (role IN ('leader', 'reviewer', 'acceptor')),
    credential_id INTEGER REFERENCES human_credentials(id),
    auth_mode TEXT NOT NULL CHECK (auth_mode IN ('project', 'local_fixture')),
    action TEXT NOT NULL,
    at INTEGER NOT NULL
);

CREATE INDEX human_actions_by_task ON human_action_audit(task_id, event_id);
