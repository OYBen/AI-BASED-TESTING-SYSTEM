CREATE TABLE master_planning_stop_commands (
    id INTEGER PRIMARY KEY,
    work_id INTEGER NOT NULL,
    generation INTEGER NOT NULL,
    runner_id TEXT NOT NULL,
    inspector_id TEXT NOT NULL REFERENCES inspector_nodes,
    manifest_digest TEXT NOT NULL,
    requested_at INTEGER NOT NULL,
    UNIQUE(work_id,generation),
    FOREIGN KEY(work_id,generation) REFERENCES master_planning_leases
);
CREATE TABLE master_planning_exit_receipts (
    command_id INTEGER PRIMARY KEY REFERENCES master_planning_stop_commands,
    exit_evidence_digest TEXT NOT NULL,
    observed_at INTEGER NOT NULL,
    recorded_at INTEGER NOT NULL
);
CREATE VIEW master_planning_unreconciled_leases AS
SELECT l.* FROM master_planning_leases l WHERE NOT EXISTS (
    SELECT 1 FROM master_planning_stop_commands c JOIN master_planning_exit_receipts e ON e.command_id=c.id
    WHERE c.work_id=l.work_id AND c.generation=l.generation
);
CREATE TABLE master_planning_results (
    work_id INTEGER PRIMARY KEY,
    generation INTEGER NOT NULL,
    manifest_digest TEXT NOT NULL,
    proposal_digest TEXT NOT NULL,
    proposal TEXT NOT NULL,
    submitted_at INTEGER NOT NULL,
    FOREIGN KEY(work_id,generation) REFERENCES master_planning_leases
);
