CREATE TABLE master_planning_leases (
    work_id INTEGER NOT NULL REFERENCES master_planning_work,
    generation INTEGER NOT NULL,
    runner_id TEXT NOT NULL,
    binding_digest TEXT NOT NULL,
    manifest_digest TEXT NOT NULL,
    acquired_at INTEGER NOT NULL,
    expires_at INTEGER NOT NULL,
    loaded_at INTEGER,
    accepted_at INTEGER,
    PRIMARY KEY(work_id,generation),
    CHECK(accepted_at IS NULL OR loaded_at IS NOT NULL)
);
