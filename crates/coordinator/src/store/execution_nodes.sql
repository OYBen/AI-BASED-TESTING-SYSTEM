CREATE TABLE execution_nodes (
    id TEXT PRIMARY KEY,
    node_name TEXT NOT NULL,
    workspace_id TEXT NOT NULL,
    project_id TEXT NOT NULL,
    legacy_project_id TEXT NOT NULL,
    roles TEXT NOT NULL,
    capabilities TEXT NOT NULL,
    package_sha256 TEXT NOT NULL,
    authorized_by TEXT NOT NULL REFERENCES workspace_principals(id),
    version INTEGER NOT NULL DEFAULT 1,
    state TEXT NOT NULL CHECK(state IN ('awaiting_registration','pending_validation','validating','active','revoked')),
    created_at INTEGER NOT NULL,
    FOREIGN KEY (workspace_id, project_id) REFERENCES workspace_projects(workspace_id,id)
);
CREATE TABLE execution_node_codes (
    code_sha256 TEXT PRIMARY KEY,
    node_id TEXT NOT NULL REFERENCES execution_nodes(id),
    expires_at INTEGER NOT NULL,
    canceled_at INTEGER,
    consumed_at INTEGER,
    exchange_digest TEXT,
    exchange_receipt TEXT
);
CREATE UNIQUE INDEX one_open_execution_node_code ON execution_node_codes(node_id) WHERE canceled_at IS NULL AND consumed_at IS NULL;
CREATE TABLE execution_node_installations (
    node_id TEXT PRIMARY KEY REFERENCES execution_nodes(id),
    installation_id TEXT NOT NULL UNIQUE,
    registered_at INTEGER NOT NULL
);
CREATE TABLE execution_node_credentials (
    token_sha256 TEXT PRIMARY KEY,
    node_id TEXT NOT NULL REFERENCES execution_nodes(id),
    component TEXT NOT NULL CHECK(component IN ('runner','inspector')),
    issued_at INTEGER NOT NULL,
    revoked_at INTEGER
);
CREATE UNIQUE INDEX one_current_node_credential ON execution_node_credentials(node_id,component) WHERE revoked_at IS NULL;
CREATE TABLE execution_node_validation (
    node_id TEXT NOT NULL REFERENCES execution_nodes(id),
    generation INTEGER NOT NULL,
    challenge TEXT NOT NULL UNIQUE,
    expires_at INTEGER NOT NULL,
    started_at INTEGER NOT NULL,
    runner_evidence TEXT,
    inspector_evidence TEXT,
    finished_at INTEGER,
    outcome TEXT,
    PRIMARY KEY(node_id,generation)
);

