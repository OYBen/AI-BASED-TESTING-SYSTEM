ALTER TABLE execution_nodes ADD COLUMN production_manifest INTEGER NOT NULL DEFAULT 0;
CREATE TABLE execution_node_inspector_readiness (
    node_id TEXT PRIMARY KEY REFERENCES execution_nodes(id),
    token_sha256 TEXT NOT NULL REFERENCES execution_node_credentials(token_sha256),
    seen_at INTEGER NOT NULL
);

CREATE TABLE execution_node_attempt_admissions (
    attempt_id INTEGER PRIMARY KEY REFERENCES attempts(id),
    inspector_sha256 TEXT NOT NULL REFERENCES execution_node_credentials(token_sha256),
    admitted_at INTEGER NOT NULL
);

