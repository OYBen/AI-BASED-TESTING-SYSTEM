-- Schema 125: Expand external_inspector_alerts rule_code CHECK to support `stalled_in_progress` (TK-01).
-- Preserves all existing alert rows and indexes without modifying immutable Schema 124 SQL.

CREATE TABLE external_inspector_alerts_new (
    id TEXT PRIMARY KEY NOT NULL,
    workspace_id TEXT NOT NULL REFERENCES workspaces(id),
    task_id INTEGER REFERENCES tasks(id),
    rule_code TEXT NOT NULL CHECK(rule_code IN (
        'no_online_runner',
        'leader_slot_starvation',
        'repeated_no_progress',
        'stalled_draining_exit',
        'stalled_in_progress'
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

INSERT INTO external_inspector_alerts_new(
    id, workspace_id, task_id, rule_code, dedupe_key, severity, state,
    title, evidence_json, recommended_action, opened_at, updated_at, closed_at, closed_reason
)
SELECT
    id, workspace_id, task_id, rule_code, dedupe_key, severity, state,
    title, evidence_json, recommended_action, opened_at, updated_at, closed_at, closed_reason
FROM external_inspector_alerts;

DROP TABLE external_inspector_alerts;
ALTER TABLE external_inspector_alerts_new RENAME TO external_inspector_alerts;

CREATE UNIQUE INDEX IF NOT EXISTS uq_external_inspector_open_dedupe
    ON external_inspector_alerts(dedupe_key)
    WHERE state = 'open';

CREATE INDEX IF NOT EXISTS idx_external_inspector_ws_state
    ON external_inspector_alerts(workspace_id, state, updated_at DESC);

CREATE INDEX IF NOT EXISTS idx_external_inspector_task_state
    ON external_inspector_alerts(task_id, state, updated_at DESC);
