-- Schema 122: P1 Runtime Assist & Test Identity Management v1.0 (Light Delivery).
-- Stores workspace test identities (DPAPI-sealed credentials), project bindings,
-- and runtime login assist requests with audit history.

CREATE TABLE runtime_assist_sealed_secrets (
    reference TEXT PRIMARY KEY NOT NULL,
    ciphertext BLOB NOT NULL CHECK(typeof(ciphertext) = 'blob' AND length(ciphertext) BETWEEN 1 AND 16384),
    created_at INTEGER NOT NULL
) WITHOUT ROWID;

CREATE TABLE workspace_test_identities (
    id TEXT PRIMARY KEY NOT NULL,
    workspace_id TEXT NOT NULL REFERENCES workspaces(id),
    alias TEXT NOT NULL,
    target_system TEXT NOT NULL,
    environment TEXT NOT NULL,
    login_url TEXT NOT NULL,
    allowed_origins TEXT NOT NULL,
    business_role TEXT NOT NULL,
    auth_method TEXT NOT NULL CHECK(auth_method IN ('password', 'manual_takeover')),
    username_masked TEXT NOT NULL,
    secret_ref TEXT REFERENCES runtime_assist_sealed_secrets(reference),
    usage_notes TEXT NOT NULL DEFAULT '',
    status TEXT NOT NULL DEFAULT 'active' CHECK(status IN ('active', 'disabled', 'removed')),
    verification_state TEXT NOT NULL DEFAULT 'unverified' CHECK(verification_state IN ('unverified', 'verified', 'failed')),
    verified_at INTEGER,
    verification_note TEXT,
    version INTEGER NOT NULL DEFAULT 1,
    created_by TEXT NOT NULL,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL,
    UNIQUE(workspace_id, alias)
);

CREATE INDEX idx_workspace_test_identities_ws ON workspace_test_identities(workspace_id, status);

CREATE TABLE project_test_identity_bindings (
    workspace_id TEXT NOT NULL,
    project_id TEXT NOT NULL,
    identity_id TEXT NOT NULL REFERENCES workspace_test_identities(id),
    environment TEXT NOT NULL,
    business_role TEXT NOT NULL,
    is_default INTEGER NOT NULL DEFAULT 0 CHECK(is_default IN (0, 1)),
    bound_by TEXT NOT NULL,
    bound_at INTEGER NOT NULL,
    PRIMARY KEY(workspace_id, project_id, identity_id),
    FOREIGN KEY(workspace_id, project_id) REFERENCES workspace_projects(workspace_id, id)
);

CREATE INDEX idx_project_identity_bindings_lookup
    ON project_test_identity_bindings(workspace_id, project_id, environment, business_role, is_default);

CREATE TABLE runtime_assist_requests (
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

CREATE INDEX idx_runtime_assist_task ON runtime_assist_requests(task_id, kind, state);
CREATE INDEX idx_runtime_assist_ws ON runtime_assist_requests(workspace_id, state, updated_at DESC);
CREATE UNIQUE INDEX uq_runtime_assist_active_slot
    ON runtime_assist_requests(task_id, activity_id, target_origin)
    WHERE state IN ('pending', 'in_progress', 'verifying', 'interrupted');

CREATE TABLE runtime_assist_events (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    assist_id TEXT NOT NULL REFERENCES runtime_assist_requests(id),
    event TEXT NOT NULL,
    actor_id TEXT NOT NULL,
    detail TEXT NOT NULL DEFAULT '{}',
    created_at INTEGER NOT NULL
);

CREATE INDEX idx_runtime_assist_events_aid ON runtime_assist_events(assist_id, id DESC);
