CREATE TABLE asset_tasks (
    id INTEGER PRIMARY KEY,
    review_id INTEGER NOT NULL REFERENCES reviews(id),
    task_id INTEGER NOT NULL UNIQUE REFERENCES tasks(id),
    project_id TEXT NOT NULL REFERENCES asset_catalog_projects(project_id),
    request_key TEXT NOT NULL,
    source_task_id INTEGER NOT NULL REFERENCES tasks(id),
    source_attempt_id INTEGER NOT NULL REFERENCES attempts(id),
    source_evidence_digest TEXT NOT NULL,
    source_outcome TEXT NOT NULL,
    source_workspace_id TEXT NOT NULL,
    asset_id TEXT NOT NULL,
    version TEXT NOT NULL,
    parent_version TEXT,
    applicable_scope TEXT NOT NULL,
    created_at INTEGER NOT NULL,
    candidate_attempt_id INTEGER REFERENCES attempts(id),
    candidate_evidence_digest TEXT,
    catalog_revision_id INTEGER REFERENCES asset_catalog_revisions(id),
    FOREIGN KEY (source_attempt_id, source_evidence_digest)
        REFERENCES evidence_uploads(attempt_id, digest),
    FOREIGN KEY (candidate_attempt_id, candidate_evidence_digest)
        REFERENCES evidence_uploads(attempt_id, digest),
    UNIQUE (review_id, request_key),
    UNIQUE (project_id, asset_id, version),
    CHECK ((candidate_attempt_id IS NULL) = (candidate_evidence_digest IS NULL)),
    CHECK ((candidate_attempt_id IS NULL) = (catalog_revision_id IS NULL))
);

CREATE TABLE asset_task_reads (
    attempt_id INTEGER PRIMARY KEY REFERENCES attempts(id),
    asset_task_id INTEGER NOT NULL REFERENCES asset_tasks(id),
    workspace_id TEXT NOT NULL,
    source_evidence_digest TEXT NOT NULL,
    read_at INTEGER NOT NULL
);
