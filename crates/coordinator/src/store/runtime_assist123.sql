-- Schema 123: Upgrade earlier Schema 122 runtime_assist_requests tables (pre-072af29)
-- to include Wave 3 cold-recovery, node affinity, wakeup generation, and active-slot uniqueness.

CREATE TABLE runtime_assist_requests_v123 (
    id TEXT PRIMARY KEY NOT NULL,
    workspace_id TEXT NOT NULL REFERENCES workspaces(id),
    project_id TEXT,
    task_id INTEGER NOT NULL REFERENCES tasks(id),
    activity_id TEXT NOT NULL DEFAULT 'default',
    kind TEXT NOT NULL CHECK(kind IN ('login', 'material', 'decision')),
    target_origin TEXT NOT NULL,
    target_url TEXT NOT NULL,
    required_role TEXT NOT NULL DEFAULT '',
    affected_summary TEXT NOT NULL DEFAULT '',
    state TEXT NOT NULL CHECK(state IN ('pending', 'in_progress', 'verifying', 'interrupted', 'resolved', 'resumed', 'closed')),
    resolution_mode TEXT CHECK(resolution_mode IN ('existing_identity', 'temporary_credential', 'manual_takeover', 'provide_material', 'provide_decision', 'skip', 'skipped')),
    identity_id TEXT REFERENCES workspace_test_identities(id),
    temporary_secret_ref TEXT REFERENCES runtime_assist_sealed_secrets(reference),
    source_attempt_id INTEGER REFERENCES attempts(id),
    affinity_node_id TEXT,
    resumed_work_generation INTEGER,
    claimed_by TEXT,
    claimed_at INTEGER,
    version INTEGER NOT NULL DEFAULT 1,
    verification_summary TEXT,
    checkpoint_json TEXT,
    closed_reason TEXT,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL
);

INSERT INTO runtime_assist_requests_v123(
    id, workspace_id, project_id, task_id, activity_id, kind, target_origin, target_url,
    required_role, affected_summary, state, resolution_mode, identity_id, temporary_secret_ref,
    claimed_by, claimed_at, version, verification_summary, checkpoint_json, closed_reason,
    created_at, updated_at
)
SELECT
    id, workspace_id, project_id, task_id, activity_id, kind, target_origin, target_url,
    required_role, affected_summary, state, resolution_mode, identity_id, temporary_secret_ref,
    claimed_by, claimed_at, version, verification_summary, checkpoint_json, closed_reason,
    created_at, updated_at
FROM runtime_assist_requests;

DROP TABLE runtime_assist_requests;
ALTER TABLE runtime_assist_requests_v123 RENAME TO runtime_assist_requests;

CREATE INDEX idx_runtime_assist_task ON runtime_assist_requests(task_id, kind, state);
CREATE INDEX idx_runtime_assist_ws ON runtime_assist_requests(workspace_id, state, updated_at DESC);
CREATE UNIQUE INDEX uq_runtime_assist_active_slot
    ON runtime_assist_requests(task_id, activity_id, target_origin)
    WHERE state IN ('pending', 'in_progress', 'verifying', 'interrupted');
