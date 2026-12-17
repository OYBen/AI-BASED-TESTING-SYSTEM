CREATE TABLE master_planning_nodes (
    runner_id TEXT PRIMARY KEY,
    binding_digest TEXT NOT NULL,
    credential_expires_at INTEGER,
    project_scopes TEXT NOT NULL,
    direct_scopes TEXT NOT NULL,
    environment TEXT NOT NULL,
    priority INTEGER NOT NULL,
    capacity INTEGER NOT NULL CHECK(capacity BETWEEN 1 AND 32),
    free_slots INTEGER NOT NULL CHECK(free_slots BETWEEN 0 AND capacity),
    busy INTEGER NOT NULL CHECK(busy IN (0,1)),
    heartbeat_at INTEGER NOT NULL
);
CREATE TABLE master_planning_dispatch (
    work_id INTEGER PRIMARY KEY REFERENCES master_planning_work,
    version INTEGER NOT NULL,
    tier INTEGER,
    priority INTEGER,
    opened_at INTEGER,
    deadline INTEGER,
    skipped TEXT NOT NULL,
    reason TEXT NOT NULL,
    eligible_fingerprint TEXT NOT NULL
);
CREATE TABLE master_planning_dispatch_events (
    work_id INTEGER NOT NULL REFERENCES master_planning_work,
    version INTEGER NOT NULL,
    tier INTEGER,
    priority INTEGER,
    opened_at INTEGER,
    deadline INTEGER,
    reason TEXT NOT NULL,
    at INTEGER NOT NULL,
    PRIMARY KEY(work_id,version)
);
CREATE TABLE master_planning_declines (
    work_id INTEGER NOT NULL REFERENCES master_planning_work,
    runner_id TEXT NOT NULL,
    PRIMARY KEY(work_id,runner_id)
);
CREATE TABLE master_planning_reservations (
    work_id INTEGER NOT NULL,
    generation INTEGER NOT NULL,
    resource_key TEXT,
    PRIMARY KEY(work_id,generation),
    FOREIGN KEY(work_id,generation) REFERENCES master_planning_leases
);
