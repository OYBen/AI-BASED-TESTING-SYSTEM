CREATE TABLE inspector_nodes (
    inspector_id TEXT PRIMARY KEY,
    runner_id TEXT NOT NULL UNIQUE,
    registered_at INTEGER NOT NULL,
    last_sequence INTEGER NOT NULL DEFAULT 0 CHECK (last_sequence >= 0)
);

CREATE TABLE inspector_commands (
    id INTEGER PRIMARY KEY,
    attempt_id INTEGER NOT NULL UNIQUE REFERENCES attempts(id),
    issued_at INTEGER NOT NULL,
    confirmed_at INTEGER
);

CREATE INDEX inspector_pending_commands ON inspector_commands(id) WHERE confirmed_at IS NULL;

INSERT INTO inspector_commands (attempt_id, issued_at)
SELECT a.id, COALESCE((SELECT max(e.at) FROM events e WHERE e.attempt_id = a.id AND e.kind = 'stop_pending'), a.lease_expires_at)
FROM attempts a WHERE a.status = 'stop_pending';

CREATE TABLE inspector_reports (
    inspector_id TEXT NOT NULL REFERENCES inspector_nodes(inspector_id),
    sequence INTEGER NOT NULL CHECK (sequence > 0),
    attempt_id INTEGER NOT NULL REFERENCES attempts(id),
    command_id INTEGER REFERENCES inspector_commands(id),
    kind TEXT NOT NULL CHECK (kind IN ('progress', 'business_wait', 'no_progress', 'failure', 'receipt')),
    payload TEXT NOT NULL,
    received_at INTEGER NOT NULL,
    PRIMARY KEY (inspector_id, sequence)
);

CREATE INDEX inspector_attempt_reports ON inspector_reports(attempt_id, sequence);

CREATE TABLE inspector_alerts (
    id INTEGER PRIMARY KEY,
    attempt_id INTEGER NOT NULL REFERENCES attempts(id),
    inspector_id TEXT NOT NULL,
    sequence INTEGER NOT NULL,
    kind TEXT NOT NULL CHECK (kind IN ('no_progress', 'repeated_failure')),
    detail TEXT NOT NULL,
    created_at INTEGER NOT NULL,
    UNIQUE (attempt_id, kind),
    FOREIGN KEY (inspector_id, sequence) REFERENCES inspector_reports(inspector_id, sequence)
);
