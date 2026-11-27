CREATE TABLE tasks (
    id INTEGER PRIMARY KEY,
    project_id TEXT NOT NULL,
    source TEXT NOT NULL,
    external_id TEXT NOT NULL,
    objective TEXT NOT NULL,
    created_at INTEGER NOT NULL,
    status TEXT NOT NULL CHECK (status IN (
        'received', 'ready', 'claimed', 'loaded', 'running', 'blocked', 'stop_pending', 'stopped', 'submitted'
    )),
    expectation TEXT,
    manifest TEXT,
    outcome TEXT CHECK (outcome IN ('passed', 'failed', 'inconclusive')),
    UNIQUE (source, external_id)
);

CREATE TABLE attempts (
    id INTEGER PRIMARY KEY,
    task_id INTEGER NOT NULL REFERENCES tasks(id),
    runner_id TEXT NOT NULL,
    generation INTEGER NOT NULL,
    lease_expires_at INTEGER NOT NULL,
    status TEXT NOT NULL CHECK (status IN (
        'claimed', 'loaded', 'running', 'blocked', 'expired', 'stop_pending', 'stopped', 'submitted'
    )),
    checkpoint TEXT,
    loaded_assets TEXT,
    load_failure TEXT,
    stop_receipt TEXT,
    reconciliation_reference TEXT,
    evidence TEXT,
    outcome TEXT CHECK (outcome IN ('passed', 'failed', 'inconclusive')),
    UNIQUE (task_id, generation)
);

CREATE UNIQUE INDEX one_active_attempt_per_task ON attempts(task_id)
    WHERE status IN ('claimed', 'loaded', 'running', 'stop_pending');

CREATE INDEX ready_tasks ON tasks(id) WHERE status = 'ready';

CREATE TABLE events (
    id INTEGER PRIMARY KEY,
    task_id INTEGER NOT NULL REFERENCES tasks(id),
    attempt_id INTEGER REFERENCES attempts(id),
    kind TEXT NOT NULL,
    at INTEGER NOT NULL
);
