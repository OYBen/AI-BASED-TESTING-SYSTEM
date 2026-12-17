-- Schema 124: Merged Wave 3+4 Convergence
-- 1. W3-R3: Rebuild uq_runtime_assist_active_slot to include 'resolved' (prevents resolved->pending collision)
-- 2. W4-02: Permanent offline node exit reconciliation (without forging exit receipts)
-- 3. W4-03: External Inspector global supervision alerts (PRD v0.4 §9 / §27.5)

DROP INDEX IF EXISTS uq_runtime_assist_active_slot;
CREATE UNIQUE INDEX uq_runtime_assist_active_slot
    ON runtime_assist_requests(task_id, activity_id, target_origin)
    WHERE state IN ('pending', 'in_progress', 'verifying', 'interrupted', 'resolved');

CREATE TABLE IF NOT EXISTS task_lifecycle_offline_reconciliations (
    work_id INTEGER NOT NULL,
    generation INTEGER NOT NULL,
    task_id INTEGER NOT NULL REFERENCES tasks(id),
    runner_id TEXT NOT NULL,
    node_last_seen_at INTEGER,
    reconciled_by TEXT NOT NULL,
    reconciled_channel TEXT NOT NULL DEFAULT 'workbench',
    reason TEXT NOT NULL,
    reconciled_at INTEGER NOT NULL,
    PRIMARY KEY(work_id, generation)
);

CREATE INDEX IF NOT EXISTS idx_offline_reconciliations_task
    ON task_lifecycle_offline_reconciliations(task_id, reconciled_at DESC);

DROP VIEW IF EXISTS master_planning_unreconciled_leases;
CREATE VIEW master_planning_unreconciled_leases AS
SELECT l.* FROM master_planning_leases l
WHERE NOT EXISTS (
    SELECT 1 FROM master_planning_stop_commands c
    JOIN master_planning_exit_receipts e ON e.command_id = c.id
    WHERE c.work_id = l.work_id AND c.generation = l.generation
)
AND NOT EXISTS (
    SELECT 1 FROM team_normal_exits x
    JOIN team_plan_proof r USING(work_id, generation)
    WHERE x.work_id = l.work_id AND x.generation = l.generation AND r.manifest_digest = l.manifest_digest
)
AND NOT EXISTS (
    SELECT 1 FROM task_lifecycle_offline_reconciliations o
    WHERE o.work_id = l.work_id AND o.generation = l.generation
);

CREATE TABLE IF NOT EXISTS external_inspector_alerts (
    id TEXT PRIMARY KEY NOT NULL,
    workspace_id TEXT NOT NULL REFERENCES workspaces(id),
    task_id INTEGER REFERENCES tasks(id),
    rule_code TEXT NOT NULL CHECK(rule_code IN (
        'no_online_runner',
        'leader_slot_starvation',
        'repeated_no_progress',
        'stalled_draining_exit'
    )),
    dedupe_key TEXT NOT NULL,
    severity TEXT NOT NULL CHECK(severity IN ('info', 'warning', 'critical')),
    state TEXT NOT NULL CHECK(state IN ('open', 'closed')),
    title TEXT NOT NULL,
    evidence_json TEXT NOT NULL DEFAULT '{}',
    recommended_action TEXT NOT NULL DEFAULT '',
    opened_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL,
    closed_at INTEGER,
    closed_reason TEXT
);

CREATE UNIQUE INDEX IF NOT EXISTS uq_external_inspector_open_dedupe
    ON external_inspector_alerts(dedupe_key)
    WHERE state = 'open';

CREATE INDEX IF NOT EXISTS idx_external_inspector_ws_state
    ON external_inspector_alerts(workspace_id, state, updated_at DESC);

CREATE INDEX IF NOT EXISTS idx_external_inspector_task_state
    ON external_inspector_alerts(task_id, state, updated_at DESC);
