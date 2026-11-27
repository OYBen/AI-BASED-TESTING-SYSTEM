CREATE TABLE seal_regression_policies (
    project_id TEXT PRIMARY KEY,
    authority_task_id INTEGER NOT NULL REFERENCES tasks(id),
    enabled INTEGER NOT NULL CHECK (enabled IN (0, 1))
);

CREATE TABLE seal_regressions (
    id INTEGER PRIMARY KEY,
    project_id TEXT NOT NULL REFERENCES seal_regression_policies(project_id),
    release_version TEXT NOT NULL,
    membership_revision INTEGER NOT NULL CHECK (membership_revision > 0),
    target_build_id TEXT,
    deployment_attempt_id INTEGER,
    deployment_evidence_digest TEXT,
    sealed_at INTEGER,
    sealed_by TEXT,
    UNIQUE (project_id, release_version),
    FOREIGN KEY (deployment_attempt_id, deployment_evidence_digest)
        REFERENCES evidence_uploads(attempt_id, digest),
    CHECK ((sealed_at IS NULL) = (target_build_id IS NULL)),
    CHECK ((sealed_at IS NULL) = (deployment_attempt_id IS NULL)),
    CHECK ((sealed_at IS NULL) = (deployment_evidence_digest IS NULL)),
    CHECK ((sealed_at IS NULL) = (sealed_by IS NULL))
);

CREATE TABLE seal_regression_members (
    regression_id INTEGER NOT NULL REFERENCES seal_regressions(id),
    defect_id INTEGER NOT NULL REFERENCES product_defects(id),
    source_task_id INTEGER REFERENCES tasks(id),
    source_attempt_id INTEGER REFERENCES attempts(id),
    source_evidence_digest TEXT,
    source_workspace_id TEXT,
    frozen_expectation TEXT,
    frozen_manifest TEXT,
    legacy_handoff TEXT,
    verification_task_id INTEGER UNIQUE REFERENCES tasks(id),
    verification_attempt_id INTEGER,
    verification_evidence_digest TEXT,
    result TEXT CHECK (result IN ('passed','still_reproduces','unable_to_run')),
    result_reason TEXT,
    recorded_at INTEGER,
    PRIMARY KEY (regression_id, defect_id),
    FOREIGN KEY (source_attempt_id, source_evidence_digest)
        REFERENCES evidence_uploads(attempt_id, digest),
    FOREIGN KEY (verification_attempt_id, verification_evidence_digest)
        REFERENCES evidence_uploads(attempt_id, digest),
    CHECK ((verification_attempt_id IS NULL) = (verification_evidence_digest IS NULL)),
    CHECK ((result IS NULL) = (recorded_at IS NULL))
);

CREATE VIEW seal_regression_disabled_tasks AS
SELECT m.verification_task_id AS task_id FROM seal_regression_members m
JOIN seal_regressions r ON r.id = m.regression_id
JOIN seal_regression_policies p ON p.project_id = r.project_id
WHERE m.verification_task_id IS NOT NULL AND p.enabled = 0;
